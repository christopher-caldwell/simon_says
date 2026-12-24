//! Operator conversation with an agent about its open question or submitted participant
//! report, and targeted revision.
use crate::{
    controller,
    git::Worktree,
    participants::latest_run,
    provider::{self, InvocationPlan},
    routing::{Clarification, Gate, PriorSubmission, SessionRef, State, Status, MAX_ANSWER_BYTES},
    store::{RunRecord, RunStore},
    Role, Snapshot, Workflow,
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// One finished exchange. Kept beside the participant run, outside its checkout.
#[derive(Debug, Serialize, Deserialize)]
pub struct Exchange {
    pub message: String,
    pub reply: String,
    /// Why the reply came from a fresh session, if it did.
    pub session_fallback: Option<String>,
    /// Set when the exchange was about an open question rather than a submitted report.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_question: Option<OpenQuestion>,
}
/// Which question was open. Only the asking assignment sees the exchange again.
#[derive(Debug, Serialize, Deserialize)]
pub struct OpenQuestion {
    pub request_id: String,
    pub stage: String,
    pub visit: u32,
    pub gate: Gate,
    pub role: String,
}
const DIR: &str = "discussions";

/// An earlier answer as the asking role sees it again.
pub(crate) fn answered(c: &Clarification) -> Value {
    let mut value = json!({"request_id": c.request_id, "question": c.question, "answer": c.answer});
    if !c.report.is_empty() {
        value["report"] = json!(c.report);
    }
    value
}

/// This assignment's completed exchanges in order. An interrupted one has no reply and is
/// never replayed. Exchanges about a submitted report belong to the participant's Worker.
pub(crate) fn thread(run_dir: &Path, state: &State, role: &str) -> Vec<Value> {
    (1..)
        .map(|n| run_dir.join(DIR).join(n.to_string()))
        .take_while(|dir| dir.is_dir())
        .filter_map(|dir| fs::read(dir.join("reply.json")).ok())
        .filter_map(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .filter(|exchange| match exchange.get("open_question") {
            None => state.gate == Gate::Worker,
            Some(q) => {
                q["stage"] == json!(state.stage)
                    && q["visit"] == json!(state.stage_transitions)
                    && q["gate"] == json!(state.gate)
                    && q["role"] == json!(role)
            }
        })
        .collect()
}

pub(crate) struct Submitted {
    pub(crate) parent: RunRecord,
    pub(crate) store: RunStore,
    pub(crate) record: RunRecord,
    snapshot: Snapshot,
    workflow: Workflow,
    worktree: Worktree,
}
/// Resolve only IDs declared in the current stage, before using them as paths.
fn participant_run(run_dir: &Path, participant: &str) -> Result<(RunRecord, std::path::PathBuf)> {
    let (parent, snapshot) = RunStore::read_verified(run_dir)?;
    let workflow: Workflow = toml::from_str(&snapshot.template)?;
    ensure!(
        parent.state.status != Status::Complete
            && workflow
                .stages
                .get(&parent.state.stage)
                .is_some_and(|s| s.participants.contains_key(participant)),
        "{participant} is not a participant of a stage that is still open"
    );
    let dir = latest_run(
        &run_dir.canonicalize()?,
        &parent.state.stage,
        parent.state.stage_transitions,
        participant,
    )
    .context("that participant has not started")?;
    Ok((parent, dir))
}

/// Lock one submitted report that the parent has not yet advanced past.
pub(crate) fn submitted(run_dir: &Path, participant: &str) -> Result<Submitted> {
    let (parent, dir) = participant_run(run_dir, participant)?;
    let store = RunStore::open(&dir)?;
    // Read the parent again: it cannot advance while this participant's run is held.
    let (current, current_dir) = participant_run(run_dir, participant)?;
    ensure!(
        current_dir == dir && current.state.stage_transitions == parent.state.stage_transitions,
        "the stage has already advanced"
    );
    let (record, snapshot) = store.load()?;
    ensure!(
        record.state.status == Status::Complete,
        "{participant} has no submitted report (status {:?})",
        record.state.status
    );
    let workflow: Workflow = toml::from_str(&snapshot.template)?;
    let worktree: Worktree = serde_json::from_value(record.worktree.clone())?;
    worktree
        .verify_candidate(&record.state.accepted_commit, &record.state.accepted_commit)
        .context("the participant checkout no longer matches its submission; preserve the extra changes elsewhere first")?;
    Ok(Submitted {
        parent: current,
        store,
        record,
        snapshot,
        workflow,
        worktree,
    })
}
fn role_of(workflow: &Workflow, stage: &str) -> Result<(String, Role)> {
    let name = workflow.stages[stage].worker.clone();
    let role = workflow.roles.get(&name).context("role not found")?.clone();
    Ok((name, role))
}

fn check_message(message: &str) -> Result<()> {
    ensure!(
        !message.trim().is_empty() && message.len() <= MAX_ANSWER_BYTES,
        "message must be nonempty and at most {MAX_ANSWER_BYTES} bytes"
    );
    Ok(())
}

/// Reopen exactly this assignment. The submitted report is retained; the parent waits for
/// the replacement. This spends none of the retry limit.
pub fn revise(run_dir: &Path, participant: &str, request: &str) -> Result<()> {
    check_message(request)?;
    let Submitted {
        parent,
        store,
        mut record,
        ..
    } = submitted(run_dir, participant)?;
    let report = record
        .state
        .last_transition
        .as_ref()
        .and_then(|t| t.report.clone())
        .context("submitted report missing")?;
    record.state.prior_submissions.push(PriorSubmission {
        revision: record.state.prior_submissions.len() + 1,
        report,
        commit: record.state.accepted_commit.clone(),
    });
    record.state.revision = Some(request.to_owned());
    record.state.continuing = true;
    record.state.status = Status::Ready;
    record.state.gate = Gate::Worker;
    record.state.stage_transitions = record.state.stage_transitions.saturating_sub(1);
    record.state.last_transition = parent.state.last_transition;
    store.save(&record)?;
    store.append_event("revision_requested", json!({"request": request}));
    Ok(())
}

/// A new exchange directory and the assignment's earlier exchanges.
struct Turn {
    n: usize,
    dir: PathBuf,
    earlier: Vec<Value>,
}
impl Turn {
    fn open(store: &RunStore, state: &State, role: &str) -> Result<Self> {
        let earlier = thread(store.root(), state, role);
        let root = store.root().join(DIR);
        fs::create_dir_all(&root)?;
        let mut n = 1;
        while root.join(n.to_string()).exists() {
            n += 1;
        }
        let dir = root.join(n.to_string());
        fs::create_dir(&dir)?;
        Ok(Self { n, dir, earlier })
    }
}

struct Told {
    response: String,
    session_id: Option<String>,
    fallback: Option<String>,
}

/// One provider call, resuming `session` or, if it no longer exists, disclosing a fresh one.
fn converse(
    role: &Role,
    cwd: &Path,
    turn: &Turn,
    mut packet: Value,
    prompt: impl Fn(&Value) -> String,
    mut session: Option<String>,
    mut fallback: Option<String>,
) -> Result<Told> {
    let outcome = loop {
        let dir = match &fallback {
            Some(_) if session.is_none() => turn.dir.join("fresh"),
            _ => turn.dir.join("resumed"),
        };
        fs::create_dir(&dir)?;
        if let Some(reason) = &fallback {
            packet["session_fallback"] = json!(reason);
        }
        let prompt = prompt(&packet);
        let packet_path = dir.join("packet.json");
        fs::write(&packet_path, serde_json::to_vec_pretty(&packet)?)?;
        // Only Worker sessions are ever recorded, so `session` is absent for other gates.
        let mut plan: InvocationPlan = provider::prepare_with_session(
            role,
            Gate::Worker,
            &prompt,
            cwd,
            &packet_path,
            session.as_deref(),
        )?;
        let scratch = dir.join("scratch");
        fs::create_dir(&scratch)?;
        plan.env = provider::scratch_environment(role, &scratch)?;
        plan.scratch = Some(scratch);
        fs::write(
            dir.join("invocation.json"),
            serde_json::to_vec_pretty(&plan)?,
        )?;
        match provider::invoke_cancellable(&plan, &dir, None) {
            Ok(outcome) => {
                // Uncertain: keep neither the reply nor the other session.
                if let (Some(expected), Some(observed)) = (&session, &outcome.session_id) {
                    ensure!(
                        expected == observed,
                        "resumed agent reported a different session; the reply was not accepted and nothing was replayed; inspect {}",
                        turn.dir.display()
                    );
                }
                break outcome;
            }
            Err(error) => {
                let Some(missing) = error.downcast_ref::<provider::SessionUnavailable>() else {
                    return Err(error);
                };
                fallback = Some(missing.0.clone());
                session = None;
            }
        }
    };
    ensure!(
        outcome.success,
        "discussion failed; inspect {}",
        turn.dir.display()
    );
    Ok(Told {
        response: outcome
            .response
            .context("provider returned no reply")?
            .trim()
            .to_owned(),
        session_id: outcome.session_id,
        fallback,
    })
}

/// Discussion launches the role again, which is only harmless for a native agent: a command
/// role would repeat its command, and a fixture run must launch nothing.
fn require_native_agent(role: &Role, snapshot: &Snapshot) -> Result<()> {
    ensure!(
        role.kind == "agent" && snapshot.agent_fixtures.is_none(),
        "discuss is only available for native agent roles; nothing was run"
    );
    Ok(())
}

fn recorded_session(state: &State, role_name: &str, role: &Role) -> Option<String> {
    state
        .sessions
        .get(role_name)
        .filter(|s| Some(s.adapter.as_str()) == role.adapter.as_deref())
        .map(|s| s.id.clone())
}

/// Save the reply, and the Worker's session so that its next turn continues this thread.
fn record_exchange(
    store: &RunStore,
    record: &mut RunRecord,
    turn: &Turn,
    reply: &Exchange,
    session: Option<(&str, &Role, Option<String>)>,
) -> Result<()> {
    fs::write(
        turn.dir.join("reply.json"),
        serde_json::to_vec_pretty(reply)?,
    )?;
    if let Some((role_name, role, id)) = session {
        if reply.session_fallback.is_some() {
            record.state.sessions.remove(role_name);
        }
        if let (Some(id), Some(adapter)) = (id, &role.adapter) {
            if provider::canonical_session(&id) {
                record.state.sessions.insert(
                    role_name.to_owned(),
                    SessionRef {
                        adapter: adapter.clone(),
                        id,
                    },
                );
            }
        }
    }
    store.save(record)?;
    store.append_event("discussed", json!({"exchange": turn.n}));
    Ok(())
}

/// Talk to an agent without answering, submitting or changing anything. With a participant,
/// about its open question or submitted report; without, about the run's open question.
pub fn discuss(run_dir: &Path, participant: Option<&str>, message: &str) -> Result<Exchange> {
    check_message(message)?;
    let Some(id) = participant else {
        return discuss_question(run_dir, message);
    };
    let (_, dir) = participant_run(run_dir, id)?;
    if RunStore::read_status(&dir)?.state.status == Status::AwaitingClarification {
        discuss_question(&dir, message)
    } else {
        discuss_submission(run_dir, id, message)
    }
}

/// The question stays open under the same request ID; `answer` still has to answer it.
fn discuss_question(run_dir: &Path, message: &str) -> Result<Exchange> {
    let store = RunStore::open(run_dir)?;
    let (mut record, snapshot) = store.load()?;
    let workflow: Workflow = toml::from_str(&snapshot.template)?;
    let (pending, worktree) = controller::pending_question(&store, &record, &workflow)?;
    let role = workflow
        .roles
        .get(&pending.role)
        .context("role not found")?;
    require_native_agent(role, &snapshot)?;
    // The exact context the question was asked in.
    let asked: Value = serde_json::from_slice(&crate::store::read_regular(
        &store
            .root()
            .join("actions")
            .join(&pending.action_id)
            .join("packet.json"),
    )?)?;
    let checkout: Worktree = match pending.gate {
        Gate::Worker => worktree.clone(),
        _ => serde_json::from_value(asked["review_worktree"].clone())
            .context("the asking action has no review checkout")?,
    };
    let before = checkout.fingerprint()?;
    let turn = Turn::open(&store, &record.state, &pending.role)?;
    let (session, fallback) = if pending.gate == Gate::Worker {
        let session = recorded_session(&record.state, &pending.role, role);
        let fallback = session
            .is_none()
            .then(|| "no provider session was recorded for this assignment".to_owned());
        (session, fallback)
    } else {
        let reason = "review and unblock actions have no saved session";
        (None, Some(reason.to_owned()))
    };
    let packet = json!({"run_id": record.run_id, "action_id": format!("discussion-{}", turn.n),
        "stage": pending.stage, "gate": pending.gate, "role": pending.role,
        "original_action": asked,
        "discussion": {"request_id": pending.request_id, "question": pending.question,
            "report": pending.report, "earlier": turn.earlier, "message": message}});
    let told = converse(
        role,
        &checkout.path,
        &turn,
        packet,
        |packet| {
            format!("You asked the operator a question during an assignment and it is still open. The packet below is context: original_action is that assignment as you received it, and its JSON response format does not apply now. Packet: {packet}\n\nThis is a conversation to help the operator answer. Reply in plain text to the operator's message below. Nothing here answers the question or continues the assignment; the operator answers it separately when ready. Do not change or create files.\n\nOperator: {message}")
        },
        session,
        fallback,
    );
    // Checked even when the call failed.
    ensure!(
        checkout.fingerprint().is_ok_and(|after| after == before),
        "the discussion changed the checkout; the question is still open, inspect {} and undo those edits before answering",
        checkout.path.display()
    );
    let told = told?;
    let reply = Exchange {
        message: message.to_owned(),
        reply: told.response,
        session_fallback: told.fallback,
        open_question: Some(OpenQuestion {
            request_id: pending.request_id,
            stage: pending.stage,
            visit: pending.visit,
            gate: pending.gate,
            role: pending.role.clone(),
        }),
    };
    let session = (pending.gate == Gate::Worker).then(|| {
        if reply.session_fallback.is_some() {
            record.state.session_fallback = reply.session_fallback.clone();
        }
        (pending.role.as_str(), role, told.session_id)
    });
    record_exchange(&store, &mut record, &turn, &reply, session)?;
    Ok(reply)
}

/// Ask the participant about its report. The report, checkpoint and state stay as submitted.
fn discuss_submission(run_dir: &Path, participant: &str, message: &str) -> Result<Exchange> {
    let Submitted {
        parent,
        store,
        mut record,
        snapshot,
        workflow,
        worktree,
    } = submitted(run_dir, participant)?;
    let stage_name = record.state.stage.clone();
    let (role_name, role) = role_of(&workflow, &stage_name)?;
    require_native_agent(&role, &snapshot)?;
    let turn = Turn::open(&store, &record.state, &role_name)?;
    let session = recorded_session(&record.state, &role_name, &role);
    let fallback = session
        .is_none()
        .then(|| "no provider session was recorded for this assignment".to_owned());
    let report = record
        .state
        .last_transition
        .as_ref()
        .and_then(|t| t.report.clone());
    let packet = json!({"run_id": record.run_id, "action_id": format!("discussion-{}", turn.n),
        "stage": stage_name, "gate": Gate::Worker, "role": role_name,
        "run_context": snapshot.run_context,
        // The participant's own result replaced this handoff in its run record.
        "last_transition": parent.state.last_transition,
        "original_instructions": snapshot.files.get(&workflow.stages[&stage_name].instructions),
        "original_profile": role.profile.as_ref().and_then(|p| snapshot.files.get(p)),
        "clarification": {"answers": record.state.clarifications.iter().map(answered).collect::<Vec<_>>()},
        "discussion": {"report": report, "commit": record.state.accepted_commit,
            "earlier": turn.earlier, "message": message}});
    // The request comes last, so the finished assignment does not read as the task.
    let told = converse(
        &role,
        &worktree.path,
        &turn,
        packet,
        |packet| {
            format!("You already submitted the report for an earlier assignment, and the operator now wants to talk about it. The packet below is historical context. original_instructions and original_profile governed that finished assignment; they are not a request to do it again, and its JSON response format does not apply now. Packet: {packet}\n\nThis is a conversation. Reply in plain text to the operator's message below, using the report, answers and earlier discussion above. Do not change or create files; nothing here changes your submission.\n\nOperator: {message}")
        },
        session,
        fallback,
    )?;
    worktree
        .verify_candidate(&record.state.accepted_commit, &record.state.accepted_commit)
        .context("the discussion changed the checkout; the submission is unchanged, preserve or remove those edits")?;
    let reply = Exchange {
        message: message.to_owned(),
        reply: told.response,
        session_fallback: told.fallback,
        open_question: None,
    };
    let session = Some((role_name.as_str(), &role, told.session_id));
    record_exchange(&store, &mut record, &turn, &reply, session)?;
    Ok(reply)
}
