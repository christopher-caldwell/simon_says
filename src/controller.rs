use crate::{
    artifact,
    git::{InitializationIntent, InitializationPhase, Worktree},
    provider,
    routing::{Gate, Response, State, Status},
    store::{recovery_commit, RunRecord, RunStore},
    Snapshot, Workflow,
};
use anyhow::{ensure, Context, Result};
use serde_json::json;
use std::{fs, io::Write, path::Path};

pub fn initialize(template: &Path, project: &Path, run_dir: &Path) -> Result<()> {
    initialize_with_context(template, project, run_dir, None)
}
/// Bind optional run-specific context before any checkout or action.
pub fn initialize_with_context(
    template: &Path,
    project: &Path,
    run_dir: &Path,
    context: Option<&Path>,
) -> Result<()> {
    initialize_with_options(template, project, run_dir, context, None)
}
/// As `initialize_with_context`, optionally freezing deterministic agent fixtures that
/// replace every native agent role for the whole run.
pub fn initialize_with_options(
    template: &Path,
    project: &Path,
    run_dir: &Path,
    context: Option<&Path>,
    agent_fixtures: Option<&Path>,
) -> Result<()> {
    let mut snapshot = Snapshot::create(template)?;
    if let Some(path) = context {
        snapshot = snapshot.with_context(path)?;
    }
    if let Some(path) = agent_fixtures {
        snapshot = snapshot.with_agent_fixtures(path)?;
    }
    let workflow: Workflow = toml::from_str(&snapshot.template)?;
    ensure!(
        workflow.continuation.is_none(),
        "this workflow declares a [continuation] contract; start it with `simon-says continue create`, not `run`"
    );
    let intent = InitializationIntent::capture(project, run_dir).context(
        "initialization preflight failed before creating a run record; Git filters may have caused external effects",
    )?;
    // Fail before creating a run if declared project authority is absent or unsafe.
    for path in &workflow.frozen_project_files {
        artifact::tracked_blob(&intent.source, &intent.baseline, path)
            .with_context(|| format!("frozen project file {path}"))?;
    }
    let (store, mut record) = reserve_initialization(run_dir, &snapshot, &workflow, &intent)?;
    finish_initialization(&store, &mut record, &workflow, false, false, false)
}
/// Durably record the snapshot and checkout intent as `initializing`, before any checkout.
pub(crate) fn reserve_initialization(
    run_dir: &Path,
    snapshot: &Snapshot,
    workflow: &Workflow,
    intent: &InitializationIntent,
) -> Result<(RunStore, RunRecord)> {
    let mut record = RunRecord {
        version: 1,
        run_id: run_dir
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("run")
            .to_owned(),
        snapshot_digest: snapshot.sha256.clone(),
        state: State::new(workflow, String::new()),
        next_action: 0,
        worktree: serde_json::to_value(intent)?,
    };
    record.state.status = Status::Initializing;
    let store = RunStore::create(run_dir, snapshot, &record)?;
    Ok((store, record))
}
/// Complete a reserved initialization with no recovery flags.
pub(crate) fn finish_reserved(store: &RunStore) -> Result<()> {
    let (mut record, snapshot) = store.load()?;
    let workflow: Workflow = toml::from_str(&snapshot.template)?;
    finish_initialization(store, &mut record, &workflow, false, false, false)
}
fn empty_directory(path: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(path)?;
    ensure!(
        meta.is_dir() && !meta.file_type().is_symlink(),
        "unsafe initialization directory {}",
        path.display()
    );
    ensure!(
        fs::read_dir(path)?.next().is_none(),
        "initialization directory is not empty: {}",
        path.display()
    );
    Ok(())
}
fn finish_initialization(
    store: &RunStore,
    record: &mut RunRecord,
    workflow: &Workflow,
    acknowledge: bool,
    retry_create: bool,
    adopt_existing: bool,
) -> Result<()> {
    ensure!(
        !(retry_create && adopt_existing),
        "--retry-create and --adopt-existing are mutually exclusive"
    );
    ensure!(
        record.state.status == Status::Initializing,
        "run is not initializing"
    );
    let mut expected = State::new(workflow, String::new());
    expected.status = Status::Initializing;
    ensure!(
        serde_json::to_value(&record.state)? == serde_json::to_value(&expected)?
            && record.next_action == 0,
        "initialization state contains unexpected action data"
    );
    empty_directory(&store.root().join("actions"))?;
    let reviews = store.root().join("reviews");
    match fs::symlink_metadata(&reviews) {
        Ok(_) => empty_directory(&reviews)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
    }
    let mut intent: InitializationIntent = serde_json::from_value(record.worktree.clone())
        .context(
            "initialization intent missing or invalid; legacy runs require manual reconciliation",
        )?;
    crate::continuation::verify_initialization_binding(&store.load()?.1, &intent)?;
    let worktree = match intent.phase {
        InitializationPhase::Reserved => {
            ensure!(
                !adopt_existing,
                "--adopt-existing requires an uncertain creating state"
            );
            intent.phase = InitializationPhase::Creating;
            record.worktree = serde_json::to_value(&intent)?;
            store.save(record)?;
            intent.create(store.root())?
        }
        InitializationPhase::Creating => {
            ensure!(acknowledge, "checkout creation is uncertain; confirm Git processes exited and reconcile external effects with --acknowledge-external-effects");
            if intent.target_exists(store.root())? {
                ensure!(adopt_existing, "worktree target exists; --adopt-existing is required to explicitly adopt it after reconciliation");
                intent.adopt(store.root())?
            } else {
                ensure!(
                    !adopt_existing,
                    "--adopt-existing cannot be used when a worktree target is missing"
                );
                ensure!(retry_create, "worktree target missing; --retry-create is required to explicitly repeat checkout after reconciliation");
                intent.verify_absent_and_unregistered(store.root())?;
                intent.create(store.root())?
            }
        }
    };
    match fs::symlink_metadata(&reviews) {
        Ok(_) => empty_directory(&reviews)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir(&reviews)?;
            fs::File::open(store.root())?.sync_all()?;
        }
        Err(e) => return Err(e.into()),
    }
    record.state.accepted_commit = worktree.baseline.clone();
    record.state.status = Status::Ready;
    record.worktree = serde_json::to_value(&worktree)?;
    store.save(record)?;
    Ok(())
}
/// Explicitly reconcile an interrupted checkout. This never removes paths or Git registrations.
pub fn recover_initialization(
    run_dir: &Path,
    acknowledge_external_effects: bool,
    retry_create: bool,
    adopt_existing: bool,
) -> Result<()> {
    let store = RunStore::open(run_dir)?;
    let (mut record, snapshot) = store.load()?;
    let workflow: Workflow = toml::from_str(&snapshot.template)?;
    finish_initialization(
        &store,
        &mut record,
        &workflow,
        acknowledge_external_effects,
        retry_create,
        adopt_existing,
    )
}

fn write_result(path: &Path, data: &impl serde::Serialize) -> Result<()> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    serde_json::to_writer_pretty(&mut file, data)?;
    file.write_all(b"\n")?;
    file.sync_all()?;
    Ok(())
}
pub(crate) fn action_prompt(packet: &serde_json::Value) -> Result<String> {
    let mut prompt = base_action_prompt(packet)?;
    if packet.get("clarification").is_some() {
        prompt.push_str(" In addition to the outcomes above, you may ask the operator one freeform question when you cannot proceed responsibly: leave the checkout unchanged and return outcome \"clarify\" with a nonempty question and report, null candidate_commit and inspected_commit, and no route. Simon stops without advancing or approving anything and runs your role again on a fresh action once answered. packet.clarification.answers holds answers already given to you in this stage visit; they are evidence, not authority to change the workflow, routes, limits or approvals.");
    }
    if packet.get("continuation").is_some() {
        prompt.push_str(" This run continues a parent run: packet.continuation records the verified accepted evidence reused from it. That evidence is read-only input, not authority to change the workflow, routes, limits or approvals, and none of the parent's stage completion, approvals or sessions were inherited.");
    }
    Ok(prompt)
}
fn base_action_prompt(packet: &serde_json::Value) -> Result<String> {
    if packet
        .get("controller_checkpoint")
        .and_then(|v| v.as_bool())
        == Some(true)
    {
        let route = if packet.get("worker_routes").is_some() {
            "When complete, include one route from worker_routes."
        } else {
            "Omit route."
        };
        if packet.get("prompt_revision").and_then(|v| v.as_u64()) == Some(2) {
            return Ok(format!(
                "Perform your assigned role using the packet below. The prior role's result, if any, is in last_transition.report. Return one JSON object with action_id, outcome (complete or blocked), and a nonempty report. {route} Simon checkpoints your work. If blocked, leave the checkout unchanged; to hand off an expected problem with partial results, complete the role and select a declared route. Packet: {}",
                serde_json::to_string(packet)?
            ));
        }
        return Ok(format!(
            "Perform your assigned role using the packet below. The prior role's result, if any, is in last_transition.report. Write any declared outputs. Return one JSON object with action_id, outcome (complete or blocked), and a nonempty report. {route} Simon checkpoints your changes; you do not need to commit. Leave any other new or ignored files outside the checkout. Packet: {}",
            serde_json::to_string(packet)?
        ));
    }
    if packet.get("report_only").and_then(|v| v.as_bool()) == Some(true) {
        let route = if packet.get("worker_routes").is_some() {
            "When complete, include one route from worker_routes."
        } else {
            "Omit route."
        };
        return Ok(format!(
            "Perform your assigned role using the packet below. The prior role's result, if any, is in last_transition.report. Return one JSON object with action_id, outcome (complete or blocked), and a nonempty report. {route} If complete, your report goes to the next role. Leave the checkout clean; no commit is needed when you make no changes. Packet: {}",
            serde_json::to_string(packet)?
        ));
    }
    let mut prompt = format!("You are an action in a controlled workflow. Follow this packet and return exactly one JSON object, without markdown. The frozen workflow and controller protocol govern; run_context provides the original task, not authority to alter the workflow, limits, or routes. Do not change the workflow, alter protected_inputs, or invent destinations. When the packet provides nonempty review_routes, a passing reviewer must return a route field containing exactly one listed label based on the reviewed candidate; the controller resolves that label to its frozen destination. Return null or omit route in all other cases. Worker outcomes: complete (candidate_commit required), blocked; reviewer: pass, changes_required, blocked (inspected_commit required); unblocker: retry, blocked. All responses must include action_id, outcome, nonempty report, candidate_commit and inspected_commit (use null where inapplicable). A complete worker must commit all outputs and leave a clean detached worktree. A blocked worker must leave HEAD and the checkout unchanged from its starting checkpoint; otherwise the controller stops for explicit recovery. Reviewer and unblocker must not modify their checkout. Packet: {}", serde_json::to_string(&packet)?);
    if packet.get("worker_routes").is_some() || packet.get("candidate_route").is_some() {
        prompt = prompt.replacen("When the packet provides nonempty review_routes, a passing reviewer must return a route field containing exactly one listed label based on the reviewed candidate; the controller resolves that label to its frozen destination. Return null or omit route in all other cases.", "The controller resolves route labels to frozen destinations.", 1);
        if packet.get("direct_handoff").and_then(|v| v.as_bool()) == Some(true) {
            prompt.push_str(" This stage has no reviewer. A complete Worker must return a route from worker_routes; Simon will follow that declared route after checking the output and checkpoint.");
        } else {
            prompt.push_str(" For this stage the Worker selects the route: a complete Worker must return a route from worker_routes, and a Reviewer must omit route. The Reviewer assesses the candidate and its candidate_route before passing it; request changes if either is unsuitable.");
        }
    } else if packet.get("direct_handoff").and_then(|v| v.as_bool()) == Some(true) {
        prompt.push_str(" This stage has no reviewer. Simon advances after checking the completed output and checkpoint.");
    }
    Ok(prompt)
}

/// Validate the action before checkpointing; used for execution and explicit recovery.
pub(crate) fn checkpoint_worker(
    state: &crate::routing::State,
    workflow: &Workflow,
    worktree: &Worktree,
    checkpoint: &str,
    response: &mut Response,
) -> Result<()> {
    let mut preview = state.clone();
    preview.status = Status::Running;
    let mut proposed = response.clone();
    proposed.candidate_commit = Some(checkpoint.to_owned());
    preview.apply(workflow, proposed)?;
    response.candidate_commit = Some(worktree.checkpoint_changes(checkpoint)?);
    Ok(())
}

/// Audit that an action's recorded response was committed to `state.json`. Written after the
/// state save; `state.json` stays authoritative if this line is lost.
pub(crate) fn record_applied(
    store: &RunStore,
    record: &RunRecord,
    action_id: &str,
    via: &str,
    response: &(String, Option<String>),
    transitioned: bool,
) {
    let s = &record.state;
    let mut event = json!({
        "action_id": action_id, "via": via, "response_outcome": response.0,
        "route": response.1, "status_after": s.status, "stage_after": s.stage,
        "gate_after": s.gate, "stage_transitions": s.stage_transitions,
        "accepted_commit": s.accepted_commit, "stop_reason": s.stop_reason,
    });
    if transitioned {
        if let Some(t) = &s.last_transition {
            event["transition"] = json!({"from": t.from_stage, "to": t.to_stage,
                "route": t.selected_route, "commit": t.reviewed_commit,
                "review_action": t.review_action});
        }
    }
    store.append_event("applied", event);
}
/// Persist the cancellation audit. A confirmed stop moves the run to Stopped so nothing else
/// is dispatched; an unconfirmed one returns the error and leaves the action uncertain.
fn stop_cancelled(
    store: &RunStore,
    record: &mut RunRecord,
    dir: &Path,
    error: anyhow::Error,
) -> Result<RunRecord> {
    let cancelled = error
        .downcast_ref::<provider::Cancelled>()
        .context("not a cancellation")?;
    let action_id = record.state.action_id.clone().unwrap_or_default();
    let result = if cancelled.confirmed {
        "confirmed"
    } else {
        "uncertain"
    };
    let audit = json!({"result": result, "action_id": action_id, "launched": cancelled.launched,
        "detail": cancelled.detail,
        "limits": "external effects and descendants outside the process group are not covered"});
    let _ = write_result(&dir.join("cancel-outcome.json"), &audit);
    store.append_event("cancelled", audit);
    if !cancelled.confirmed {
        return Err(error);
    }
    record.state.status = Status::Stopped;
    record.state.stop_reason = Some(format!(
        "cancelled by operator: {}; reset with --acknowledge-external-effects only after reconciling effects",
        cancelled.detail
    ));
    store.save(record)?;
    Ok(record.clone())
}
fn cancel_gate(
    store: &RunStore,
    record: &mut RunRecord,
    dir: &Path,
    watch: &provider::CancelWatch,
    detail: &str,
) -> Result<Option<RunRecord>> {
    if !watch.requested() {
        return Ok(None);
    }
    let error: anyhow::Error = provider::Cancelled {
        confirmed: true,
        launched: true,
        detail: detail.into(),
    }
    .into();
    stop_cancelled(store, record, dir, error).map(Some)
}

/// Durably ask the live controller to stop one named action. This takes no run lock and
/// signals nothing itself: only the controller that owns the child process acts on the
/// request, when it observes it before committing that action's result.
pub fn request_cancel(run_dir: &Path, expected_action: &str) -> Result<String> {
    let root = run_dir.canonicalize().context("run directory not found")?;
    let record = RunStore::read_status(&root)?;
    ensure!(
        record.state.status == Status::Running
            && record.state.action_id.as_deref() == Some(expected_action),
        "action {expected_action} is not the recorded running action (status {:?}, action {:?}); nothing to cancel",
        record.state.status,
        record.state.action_id
    );
    ensure!(
        RunStore::lock_is_held(&root)?,
        "no process holds the run lock, so no controller can act on a request and the running state is stale; nothing written. Confirm processes exited, then use reset"
    );
    let dir = root.join("actions").join(expected_action);
    let meta = fs::symlink_metadata(&dir)?;
    ensure!(
        meta.is_dir() && !meta.file_type().is_symlink() && dir.join("packet.json").is_file(),
        "action directory is not ready for a request"
    );
    let path = dir.join(provider::CANCEL_REQUEST);
    if fs::symlink_metadata(&path).is_ok() {
        let same = provider::read_cancel_request(&path).is_some_and(|r| {
            r["run_id"] == record.run_id
                && r["action_id"] == expected_action
                && r["snapshot_digest"] == record.snapshot_digest
        });
        ensure!(
            same,
            "a cancel-request.json already exists for {expected_action} but is invalid, oversized or bound to something else; the controller ignores it and no request was made. Inspect it with simon-says trace"
        );
        return Ok(format!(
            "a valid cancellation request for {expected_action} already exists; check simon-says trace {}",
            root.display()
        ));
    }
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs();
    let request = json!({"schema_version": 1, "run_id": record.run_id, "action_id": expected_action,
        "snapshot_digest": record.snapshot_digest, "requested_at_unix": at, "requester_pid": std::process::id()});
    // Complete content or no file: write privately, then publish without overwriting.
    let mut temp = tempfile::NamedTempFile::new_in(&dir)?;
    serde_json::to_writer_pretty(&mut temp, &request)?;
    temp.write_all(b"\n")?;
    temp.as_file().sync_all()?;
    match temp.persist_noclobber(&path) {
        Ok(_) => {}
        Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {
            return Ok(format!(
            "a request file for {expected_action} appeared concurrently; check simon-says trace {}",
            root.display()
        ))
        }
        Err(e) => return Err(e.error.into()),
    }
    fs::File::open(&dir)?.sync_all()?;
    // Deliberately no re-read of the state: the controller may already have acted. Whether it
    // honored the request or it was late is decided by the controller and recorded for trace.
    Ok(format!(
        "cancellation request for {expected_action} published. The controller stops the action only if it observes the request before its final check ahead of applying the result; otherwise the request is late and ignored. Check simon-says trace {} for the outcome (honored_* or late_not_applied)",
        root.display()
    ))
}

pub fn status(run_dir: &Path) -> Result<RunRecord> {
    RunStore::read_status(run_dir)
}
pub fn execute(run_dir: &Path) -> Result<RunRecord> {
    resume(run_dir, None)
}

pub fn resume(run_dir: &Path, after_answer: Option<&str>) -> Result<RunRecord> {
    let store = RunStore::open(run_dir)?;
    let record = store.load()?.0;
    if let Some(expected) = after_answer {
        ensure!(
            record.state.status == Status::Ready
                && record
                    .state
                    .clarifications
                    .last()
                    .is_some_and(|answer| answer.request_id == expected
                        && answer.stage == record.state.stage
                        && answer.gate == record.state.gate
                        && answer.visit == record.state.stage_transitions
                        && record
                            .next_action
                            .checked_sub(1)
                            .is_some_and(|n| answer.action_id == format!("action-{n}"))),
            "run is not ready immediately after that clarification"
        );
    }
    let initially_ready = record.state.status == Status::Ready;
    drop(record);
    let result = execute_locked(&store);
    if let Err(error) = &result {
        if !initially_ready {
            return result;
        }
        if let Ok((mut record, _)) = store.load() {
            if matches!(record.state.status, Status::Preparing | Status::Running) {
                if let Some(id) = &record.state.action_id {
                    if !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                    {
                        let path = store.root().join("actions").join(id).join("failure.json");
                        let _ = write_result(&path, &json!({"error": format!("{error:#}")}));
                        record.state.stop_reason = Some(format!("{error:#}"));
                        let _ = store.save(&record);
                    }
                }
            } else if record.state.status == Status::Ready {
                record.state.status = Status::Stopped;
                record.state.stop_reason = Some(format!("pre-action check failed: {error:#}"));
                let _ = store.save(&record);
            }
        }
    }
    result
}
/// Stop reason when a stage's Worker dispatch budget is spent. Reset never refunds it.
pub(crate) const ATTEMPT_BUDGET_REASON: &str = "stage attempt budget exhausted";
fn execute_locked(store: &RunStore) -> Result<RunRecord> {
    let (mut record, snapshot) = store.load()?;
    RunStore::check_resumable(&record)?;
    let workflow: Workflow = toml::from_str(&snapshot.template)?;
    let worktree: Worktree =
        serde_json::from_value(record.worktree.clone()).context("run worktree not initialized")?;
    ensure!(
        worktree.run_dir == store.root(),
        "worktree does not belong to run directory"
    );
    // Like Orchestrate, reuse a Worker session only within this uninterrupted
    // controller invocation and current stage visit. It is deliberately never
    // persisted or recovered after a crash, reset, or explicit resume.
    let mut worker_session: Option<(String, String, String)> = None;
    store.append_event(
        "controller_started",
        json!({"pid": std::process::id(), "next_action": record.next_action,
               "stage": record.state.stage, "gate": record.state.gate}),
    );
    loop {
        if record.state.status != Status::Ready {
            break;
        }
        let stage = workflow
            .stages
            .get(&record.state.stage)
            .context("invalid current stage")?;
        let checkpoint = recovery_commit(&record.state).to_string();
        let gate = record.state.gate;
        let role_name = match gate {
            Gate::Worker => &stage.worker,
            Gate::Reviewer => &stage.reviewer,
            Gate::Unblocker => &stage.unblocker,
        };
        let role = workflow.roles.get(role_name).context("role not found")?;
        if record.state.attempt_budget_exhausted(stage) {
            record.state.status = Status::Stopped;
            record.state.stop_reason = Some(ATTEMPT_BUDGET_REASON.into());
            store.save(&record)?;
            store.append_event(
                "attempt_budget_exhausted",
                json!({"stage": record.state.stage, "attempts": record.state.stage_attempts, "max_attempts": stage.max_attempts}),
            );
            continue;
        }
        // With frozen fixtures a native agent role is never launched: a missing, exhausted or
        // mismatched response stops here, before any action is prepared.
        let fixture = crate::fixtures::select(
            &snapshot,
            &workflow,
            &record.state.stage,
            gate,
            role_name,
            &store.root().join("actions"),
        )?;
        let action_id = loop {
            let id = format!("action-{}", record.next_action);
            if !store.root().join("actions").join(&id).exists()
                && !store.root().join("reviews").join(&id).exists()
            {
                break id;
            }
            record.next_action = record.next_action.checked_add(1).context("action limit")?;
        };
        store.prepare_action(&mut record, &action_id)?;
        worktree.verify_candidate(&checkpoint, &record.state.accepted_commit)?;
        artifact::frozen_paths(
            &worktree.path,
            &worktree.baseline,
            &checkpoint,
            &workflow.frozen_project_files,
        )?;
        artifact::inputs(&worktree.path, &checkpoint, stage)?;
        let review = if gate != Gate::Worker {
            let review_dir = store.root().join("reviews").join(&action_id);
            fs::create_dir(&review_dir)?;
            Some(worktree.create_review(&checkpoint, &review_dir)?)
        } else {
            None
        };
        let cwd = review.as_ref().map_or(&worktree.path, |r| &r.path);
        let instructions = snapshot
            .files
            .get(&stage.instructions)
            .context("frozen instructions missing")?;
        let profile = role
            .profile
            .as_ref()
            .map(|p| snapshot.files.get(p).context("frozen profile missing"))
            .transpose()?;
        let scratch = store.reserve(&action_id)?;
        let scratch_env = provider::scratch_environment(role, &scratch)?;
        let mut packet = json!({"scratch_env":scratch_env, "schema_version":1, "run_id":record.run_id, "action_id":action_id, "template_digest":snapshot.sha256, "workflow_purpose":workflow.purpose, "run_context":snapshot.run_context, "stage":record.state.stage, "gate":gate, "role":role_name, "baseline_commit":record.state.accepted_commit, "candidate_commit":record.state.candidate_commit, "inputs":stage.inputs, "protected_inputs":stage.protected_inputs, "outputs":stage.outputs, "output_schema":stage.output_schema.as_ref().and_then(|p| snapshot.files.get(p)), "instructions":instructions, "profile":profile, "feedback":record.state.feedback, "unblock_origin":record.state.unblock_origin, "review_routes":if gate == Gate::Reviewer { Some(stage.routes.keys().collect::<Vec<_>>()) } else { None }, "last_transition":record.state.last_transition, "review_worktree":review.as_ref()});
        crate::continuation::extend_packet(
            &mut packet,
            &snapshot,
            &worktree.path,
            &checkpoint,
            &record.state.stage,
        )?;
        if gate == Gate::Worker {
            packet["controller_checkpoint"] = json!(true);
            packet["prompt_revision"] = json!(2);
            if stage.reviewer.is_empty() {
                packet["direct_handoff"] = json!(true);
                if stage.outputs.is_empty() {
                    packet["report_only"] = json!(true);
                }
            }
        }
        if role.clarification {
            // Answers are evidence for this role and gate in this stage visit only; they are
            // separate from, and never edit, the frozen run_context.
            packet["clarification"] = json!({"may_ask": true, "answers": record.state.clarifications.iter()
                .filter(|c| c.gate == gate && c.role == *role_name && c.stage == record.state.stage && c.visit == record.state.stage_transitions)
                .map(|c| json!({"request_id": c.request_id, "question": c.question, "answer": c.answer}))
                .collect::<Vec<_>>()});
        }
        if stage.worker_selects_route() {
            if gate == Gate::Worker {
                packet["worker_routes"] = json!(stage.routes.keys().collect::<Vec<_>>());
            } else if gate == Gate::Reviewer {
                packet["review_routes"] = serde_json::Value::Null;
                packet["candidate_route"] = json!(record.state.candidate_route);
            }
        }
        let prompt = action_prompt(&packet)?;
        let packet_path = store
            .root()
            .join("actions")
            .join(&action_id)
            .join("packet.json");
        let resume_session = if gate == Gate::Worker && role.resume_worker_session {
            worker_session
                .as_ref()
                .and_then(|(stage_name, saved_role, id)| {
                    (stage_name == &record.state.stage && saved_role == role_name)
                        .then_some(id.clone())
                })
        } else {
            None
        };
        let mut plan = provider::prepare_with_session(
            role,
            gate,
            &prompt,
            cwd,
            &packet_path,
            resume_session.as_deref(),
        )?;
        plan.scratch = Some(scratch);
        plan.env = scratch_env;
        if let Some(call) = fixture {
            plan.adapter = "fixture".into();
            plan.program = "fixture".into();
            plan.argv.clear();
            plan.stdin_prompt = None;
            plan.session_in = None;
            plan.fixture = Some(call);
        } else if role.kind == "agent" {
            ensure!(
                snapshot.agent_fixtures.is_none(),
                "agent fixtures are frozen; refusing to launch a live agent"
            );
        }
        let dir = store.begin(&mut record, &packet, &plan)?;
        let watch = provider::CancelWatch {
            path: dir.join(provider::CANCEL_REQUEST),
            run_id: record.run_id.clone(),
            action_id: action_id.clone(),
            snapshot_digest: snapshot.sha256.clone(),
        };
        let outcome = match provider::invoke_cancellable(&plan, &dir, Some(&watch)) {
            Ok(outcome) => outcome,
            Err(error) => {
                if error.downcast_ref::<provider::Cancelled>().is_some() {
                    return stop_cancelled(store, &mut record, &dir, error);
                }
                return Err(error);
            }
        };
        let observed = store.load();
        let authority_matches =
            observed
                .as_ref()
                .is_ok_and(|(observed_record, observed_snapshot)| {
                    serde_json::to_value(observed_record).ok() == serde_json::to_value(&record).ok()
                        && serde_json::to_value(observed_snapshot).ok()
                            == serde_json::to_value(&snapshot).ok()
                });
        if !authority_matches {
            store
                .restore_trusted(&record, &snapshot)
                .context("could not restore trusted running state")?;
            anyhow::bail!("run authority or state changed during action; restored uncertain running state; reset required");
        }
        for name in ["packet.json", "invocation.json", "stdout.txt", "stderr.txt"] {
            let metadata = fs::symlink_metadata(dir.join(name))?;
            ensure!(
                metadata.is_file() && !metadata.file_type().is_symlink(),
                "unsafe action record {name}"
            );
        }
        let observed_packet: serde_json::Value =
            serde_json::from_slice(&fs::read(dir.join("packet.json"))?)?;
        let observed_plan: serde_json::Value =
            serde_json::from_slice(&fs::read(dir.join("invocation.json"))?)?;
        ensure!(
            observed_packet == packet && observed_plan == serde_json::to_value(&plan)?,
            "action packet or invocation changed during execution"
        );
        write_result(&dir.join("outcome.json"), &outcome)?;
        // Cancellation ordering, check 1: a request durable before this point wins over an
        // outcome that is only recorded evidence. Nothing is corrected, checkpointed or applied.
        if let Some(stopped) = cancel_gate(store, &mut record, &dir, &watch, "cancellation was requested after the process exited but before its outcome was accepted; the recorded outcome was not applied")? {
            return Ok(stopped);
        }
        ensure!(
            outcome.success,
            "action {action_id} failed with exit {:?}; reset required",
            outcome.exit_code
        );
        let original = outcome
            .response
            .as_deref()
            .context("provider returned no response")?;
        let parsed = serde_json::from_str::<Response>(original);
        let missing_route = parsed.as_ref().is_ok_and(|response| {
            gate == Gate::Worker
                && stage.worker_selects_route()
                && response.action_id == action_id
                && response.outcome == "complete"
                && !response.report.trim().is_empty()
                && response.route.is_none()
        });
        let malformed_json = serde_json::from_str::<serde_json::Value>(original).is_err();
        let needs_correction = role.kind == "agent"
            && snapshot.agent_fixtures.is_none()
            && gate == Gate::Worker
            && (malformed_json || missing_route);
        let mut response: Response = if needs_correction {
            // One formatting-only invocation, recorded under the original action.
            // It is never used for failed providers, invalid routes or replay.
            let correction_prompt = if missing_route {
                let report = &parsed.as_ref().unwrap().report;
                let labels: Vec<_> = stage.routes.keys().collect();
                format!("Your completed action omitted the required top-level route. Return only a JSON object with one field named route, containing your intended choice from the allowed labels. Follow your original report; never invent a decision. If it does not state a choice, return {{\"route\":null}}. Do not use tools, change files, or repeat any work. Allowed labels: {}. Original report: {}", serde_json::to_string(&labels)?, serde_json::to_string(report)?)
            } else {
                let route_instruction = if stage.worker_selects_route() {
                    format!(" If complete, put route at the top level, alongside action_id, outcome, and report, not inside report. Use the decision in your original response and select one allowed route: {}.", serde_json::to_string(&stage.routes.keys().collect::<Vec<_>>())?)
                } else {
                    String::new()
                };
                format!("Your completed action did not return the required JSON response. Reformat your original response as one JSON object with action_id, outcome, report, and any applicable route, candidate_commit, and inspected_commit fields.{route_instruction} Preserve the original meaning and action identity; do not invent a decision. Do not use tools, change files, or repeat any work. Original response: {}", serde_json::to_string(original)?)
            };
            let correction_dir = dir.join("format-correction");
            fs::create_dir(&correction_dir)?;
            let mut correction_plan =
                provider::prepare(role, gate, &correction_prompt, cwd, &packet_path)?;
            correction_plan.scratch = plan.scratch.clone();
            correction_plan.env = plan.env.clone();
            write_result(&correction_dir.join("invocation.json"), &correction_plan)?;
            fs::File::open(&correction_dir)?.sync_all()?;
            fs::File::open(&dir)?.sync_all()?;
            record.state.stop_reason = Some("response format correction in progress".into());
            store.save(&record)?;
            let corrected =
                match provider::invoke_cancellable(&correction_plan, &correction_dir, Some(&watch))
                {
                    Ok(corrected) => corrected,
                    Err(error) => {
                        if error.downcast_ref::<provider::Cancelled>().is_some() {
                            return stop_cancelled(store, &mut record, &dir, error);
                        }
                        return Err(error);
                    }
                };
            let observed = store.load();
            let authority_matches = observed.as_ref().is_ok_and(|(saved, frozen)| {
                serde_json::to_value(saved).ok() == serde_json::to_value(&record).ok()
                    && serde_json::to_value(frozen).ok() == serde_json::to_value(&snapshot).ok()
            });
            if !authority_matches {
                store
                    .restore_trusted(&record, &snapshot)
                    .context("could not restore trusted running state")?;
                anyhow::bail!("run authority changed during response correction; restored uncertain running state; reset required");
            }
            write_result(&correction_dir.join("outcome.json"), &corrected)?;
            ensure!(
                corrected.success,
                "response format correction failed; reset required"
            );
            let text = corrected
                .response
                .as_deref()
                .context("response format correction returned no response")?;
            let corrected_response = if missing_route {
                #[derive(serde::Deserialize)]
                #[serde(deny_unknown_fields)]
                struct RouteCorrection {
                    route: String,
                }
                let route: RouteCorrection = serde_json::from_str(text)
                    .context("invalid response format correction; reset required")?;
                ensure!(
                    stage.routes.contains_key(&route.route),
                    "response format correction selected an undeclared route; reset required"
                );
                let mut original_response = parsed.expect("parsed response was checked");
                original_response.route = Some(route.route);
                original_response
            } else {
                serde_json::from_str(text)
                    .context("invalid response format correction; reset required")?
            };
            record.state.stop_reason = None;
            store.save(&record)?;
            corrected_response
        } else {
            parsed.context("invalid action response; reset required")?
        };
        if response.outcome == "clarify" {
            ensure!(
                response.question.is_some(),
                "clarification requires a question; reset required"
            );
        }
        if gate == Gate::Worker
            && response.outcome == "complete"
            && response.candidate_commit.is_none()
        {
            checkpoint_worker(
                &record.state,
                &workflow,
                &worktree,
                &checkpoint,
                &mut response,
            )?;
        }
        if let Some(review) = &review {
            review
                .verify_candidate(&checkpoint, &checkpoint)
                .context("review checkout changed")?;
            review.verify_pristine()?;
            worktree.verify_candidate(&checkpoint, &record.state.accepted_commit)?;
        } else if response.outcome == "complete" {
            let candidate = response
                .candidate_commit
                .as_deref()
                .context("candidate missing")?;
            worktree.verify_candidate(candidate, &checkpoint)?;
            artifact::frozen_paths(
                &worktree.path,
                &worktree.baseline,
                candidate,
                &workflow.frozen_project_files,
            )?;
            artifact::frozen_paths(
                &worktree.path,
                &checkpoint,
                candidate,
                &stage.protected_inputs,
            )
            .context("protected stage input changed")?;
            artifact::outputs(&worktree.path, candidate, stage, &snapshot)?;
        } else {
            worktree.verify_candidate(&checkpoint, &record.state.accepted_commit)?;
        }
        if let (Some(expected), Some(observed)) =
            (resume_session.as_deref(), outcome.session_id.as_deref())
        {
            ensure!(
                expected == observed,
                "resumed Worker reported a different session; action is uncertain"
            );
        }
        let reviewer_pass = gate == Gate::Reviewer && response.outcome == "pass";
        let transitions_before = record.state.stage_transitions;
        // Check 2, the commit point: the last look before the outcome is applied. After the
        // state is saved below, a later request is late and cannot affect this action.
        if let Some(stopped) = cancel_gate(store, &mut record, &dir, &watch, "cancellation was requested before the result was applied; the checked result was not accepted and any checkpoint commit remains unaccepted evidence")? {
            return Ok(stopped);
        }
        let response_summary = (response.outcome.clone(), response.route.clone());
        if response.outcome == "clarify" {
            record.state.clarify(&workflow, response)?;
        } else {
            record.state.apply(&workflow, response)?;
        }
        store.save(&record)?;
        record_applied(
            store,
            &record,
            &action_id,
            "controller",
            &response_summary,
            record.state.stage_transitions != transitions_before,
        );
        if record.state.status == Status::AwaitingClarification {
            if let Some(p) = &record.state.pending_clarification {
                store.append_event(
                    "clarification_requested",
                    json!({"request_id": p.request_id, "action_id": p.action_id, "role": p.role,
                           "stage": p.stage, "gate": p.gate, "visit": p.visit}),
                );
            }
        }
        if record.state.stage_transitions != transitions_before {
            worker_session = None;
        } else if gate == Gate::Worker {
            worker_session = if role.resume_worker_session {
                outcome.session_id.as_deref().and_then(|id| {
                    uuid::Uuid::parse_str(id)
                        .ok()
                        .filter(|parsed| parsed.to_string() == id)
                        .map(|_| (record.state.stage.clone(), role_name.clone(), id.to_owned()))
                })
            } else {
                None
            };
        } else if reviewer_pass {
            // Even a route back to the same stage is a new stage visit.
            worker_session = None;
        }
    }
    Ok(record)
}
// Check that a pending conditional route is the one recorded by the exact
// reviewer action. Action records are durable evidence, not a hostile-user
// security boundary; the run owner still has filesystem access.
fn verify_pending_route(
    store: &RunStore,
    record: &RunRecord,
    pending: &crate::routing::PendingApproval,
) -> Result<()> {
    let suffix = pending
        .review_action
        .strip_prefix("action-")
        .context("invalid review action identity")?;
    ensure!(
        !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit()),
        "invalid review action identity"
    );
    let actions = store.root().join("actions");
    let meta = fs::symlink_metadata(&actions)?;
    ensure!(
        meta.is_dir() && !meta.file_type().is_symlink(),
        "unsafe actions directory"
    );
    let dir = actions.join(&pending.review_action);
    let meta = fs::symlink_metadata(&dir)?;
    ensure!(
        meta.is_dir() && !meta.file_type().is_symlink(),
        "unsafe review action directory"
    );
    fn read_record(path: &Path) -> Result<serde_json::Value> {
        let meta = fs::symlink_metadata(path)?;
        ensure!(
            meta.is_file() && !meta.file_type().is_symlink(),
            "unsafe review record"
        );
        let mut options = fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW);
        }
        let file = options.open(path)?;
        Ok(serde_json::from_reader(file)?)
    }
    let packet = read_record(&dir.join("packet.json"))?;
    let outcome = read_record(&dir.join("outcome.json"))?;
    ensure!(
        packet["run_id"] == record.run_id
            && packet["template_digest"] == record.snapshot_digest
            && packet["action_id"] == pending.review_action
            && packet["stage"] == pending.stage
            && packet["gate"] == "reviewer"
            && packet["candidate_commit"] == pending.commit,
        "pending approval does not match recorded review packet"
    );
    ensure!(outcome["success"] == true, "review action did not succeed");
    let response: Response = serde_json::from_str(
        outcome["response"]
            .as_str()
            .context("review response missing")?,
    )?;
    ensure!(
        response.action_id == pending.review_action
            && response.outcome == "pass"
            && response.inspected_commit.as_deref() == Some(pending.commit.as_str())
            && (response.candidate_commit.is_none()
                || response.candidate_commit.as_deref() == Some(pending.commit.as_str()))
            && if packet.get("candidate_route").is_some() {
                response.route.is_none()
                    && packet["candidate_route"].as_str() == pending.route.as_deref()
            } else {
                response.route == pending.route
            },
        "pending approval route does not match the recorded review response"
    );
    Ok(())
}

/// Approve a specific reviewed checkpoint and frozen workflow, never a mutable checkout.
pub fn approve(
    run_dir: &Path,
    expected_commit: &str,
    expected_digest: &str,
    expected_approval: &str,
    note: Option<String>,
) -> Result<RunRecord> {
    let store = RunStore::open(run_dir)?;
    let (mut record, snapshot) = store.load()?;
    ensure!(
        record.state.status == Status::AwaitingApproval,
        "run is not awaiting approval"
    );
    ensure!(
        record.snapshot_digest == expected_digest && snapshot.sha256 == expected_digest,
        "approval workflow digest does not match"
    );
    ensure!(
        record.state.accepted_commit == expected_commit,
        "approval commit does not match accepted checkpoint"
    );
    let pending = record
        .state
        .pending_approval
        .as_ref()
        .context("pending approval identity missing")?;
    ensure!(
        pending.approval_id == expected_approval
            && pending.stage == record.state.stage
            && pending.commit == expected_commit,
        "approval identity does not match pending review"
    );
    if let Some(note) = &note {
        ensure!(note.len() <= 4096, "approval note exceeds 4096 bytes");
    }
    let workflow: Workflow = toml::from_str(&snapshot.template)?;
    let stage = workflow
        .stages
        .get(&pending.stage)
        .context("pending approval stage missing")?;
    if !stage.routes.is_empty() {
        verify_pending_route(&store, &record, pending)?;
    }
    record.state.status = Status::ApprovalChecking;
    store.save(&record)?;
    let worktree: Worktree = serde_json::from_value(record.worktree.clone())?;
    ensure!(
        worktree.run_dir == store.root(),
        "worktree does not belong to run"
    );
    if let Err(error) = worktree.verify_candidate(expected_commit, expected_commit) {
        record.state.stop_reason = Some(format!("approval verification failed: {error:#}"));
        store.save(&record)?;
        return Err(error.context("approval verification failed; explicit reset is required"));
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs();
    let review_action = pending.review_action.clone();
    record.state.approve(
        &workflow,
        expected_commit,
        expected_digest,
        expected_approval,
        now,
        note,
    )?;
    store.save(&record)?;
    store.append_event(
        "approved",
        json!({"approval_id": expected_approval, "commit": expected_commit,
               "review_action": review_action, "status_after": record.state.status,
               "stage_after": record.state.stage, "stage_transitions": record.state.stage_transitions,
               "transition": record.state.last_transition.as_ref().map(|t| json!({"from": t.from_stage, "to": t.to_stage, "route": t.selected_route, "commit": t.reviewed_commit}))}),
    );
    Ok(record)
}
/// Record the answer to exactly one pending question. Runs nothing: the operator then uses
/// the normal `resume`. Takes the run lock, so racing replies cannot both succeed.
pub fn answer(run_dir: &Path, request_id: &str, answer: String) -> Result<RunRecord> {
    let store = RunStore::open(run_dir)?;
    let (mut record, snapshot) = store.load()?;
    ensure!(
        record.state.status == Status::AwaitingClarification,
        "run is not awaiting a clarification answer (status {:?}); nothing recorded",
        record.state.status
    );
    let workflow: Workflow = toml::from_str(&snapshot.template)?;
    let pending = record
        .state
        .pending_clarification
        .clone()
        .context("pending clarification missing")?;
    ensure!(
        pending.request_id == request_id,
        "request id does not match the pending clarification (stale, duplicate or another run); nothing recorded"
    );
    let stage = workflow
        .stages
        .get(&record.state.stage)
        .context("invalid current stage")?;
    let role = match record.state.gate {
        Gate::Worker => &stage.worker,
        Gate::Reviewer => &stage.reviewer,
        Gate::Unblocker => &stage.unblocker,
    };
    ensure!(
        pending.stage == record.state.stage
            && pending.gate == record.state.gate
            && &pending.role == role,
        "pending clarification no longer matches the run's stage, gate and role"
    );
    // The checkout must still be exactly the recorded checkpoint, or the same role would
    // resume on state nobody verified.
    let worktree: Worktree = serde_json::from_value(record.worktree.clone())?;
    ensure!(
        worktree.run_dir == store.root(),
        "worktree does not belong to run"
    );
    let checkpoint = recovery_commit(&record.state).to_owned();
    worktree
        .verify_candidate(&checkpoint, &record.state.accepted_commit)
        .with_context(|| format!("checkout is not the clean recorded checkpoint {checkpoint}; reset is not available while a question is open, so restore the worktree to that commit manually and retry; nothing recorded"))?;
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs();
    let bytes = answer.len();
    let digest = {
        use sha2::{Digest, Sha256};
        format!("{:x}", Sha256::digest(answer.as_bytes()))
    };
    record.state.answer(request_id, answer, at)?;
    store.save(&record)?;
    store.append_event(
        "clarification_answered",
        json!({"request_id": request_id, "action_id": pending.action_id, "role": pending.role,
               "answer_bytes": bytes, "answer_sha256": digest, "status_after": record.state.status}),
    );
    Ok(record)
}
/// Explicit operator acknowledgment is required because Git cannot undo external effects.
pub fn reset(run_dir: &Path, acknowledge_external_effects: bool) -> Result<()> {
    ensure!(acknowledge_external_effects, "reset requires --acknowledge-external-effects after confirming any previous action process has exited and reconciling external effects");
    let store = RunStore::open(run_dir)?;
    let (mut record, _) = store.load()?;
    ensure!(
        matches!(
            record.state.status,
            Status::Preparing | Status::Running | Status::Stopped | Status::ApprovalChecking
        ),
        "reset requires uncertain preparation, execution, approval checking or stopped state"
    );
    ensure!(
        !matches!(
            record.state.stop_reason.as_deref(),
            Some(
                "workflow stage transition limit reached"
                    | "workflow stage transition counter overflow"
                    | ATTEMPT_BUDGET_REASON
            )
        ),
        "workflow transition or stage attempt budget is exhausted; reset cannot authorize additional actions"
    );
    let worktree: Worktree = serde_json::from_value(record.worktree.clone())?;
    ensure!(
        worktree.run_dir == store.root(),
        "worktree does not belong to run"
    );
    let approval_checking = record.state.status == Status::ApprovalChecking;
    if approval_checking {
        let pending = record
            .state
            .pending_approval
            .as_ref()
            .context("pending approval identity missing")?;
        ensure!(
            pending.stage == record.state.stage
                && pending.commit == record.state.accepted_commit
                && !pending.approval_id.is_empty(),
            "pending approval identity is inconsistent"
        );
    }
    let checkpoint = recovery_commit(&record.state).to_owned();
    worktree.reset_to(&checkpoint)?;
    let reset_event = json!({"from_status": record.state.status, "action_id": record.state.action_id,
        "stop_reason": record.state.stop_reason, "restored_commit": checkpoint});
    if approval_checking {
        record.state.status = Status::AwaitingApproval;
        record.state.stop_reason = None;
        store.save(&record)?;
        store.append_event("reset", reset_event);
        return Ok(());
    }
    if record.state.gate == Gate::Unblocker {
        record.state.gate = record
            .state
            .unblock_origin
            .take()
            .context("missing unblock origin")?;
    }
    if record.state.stop_reason.as_deref() == Some("review cycle limit reached") {
        record.state.gate = Gate::Worker;
        record.state.review_cycles = 0;
    }
    record.state.status = Status::Ready;
    record.state.action_id = None;
    record.state.stop_reason = None;
    record.state.unblock_used = false;
    store.save(&record)?;
    store.append_event("reset", reset_event);
    Ok(())
}

#[cfg(test)]
mod prompt_tests {
    use super::*;

    #[test]
    fn worker_prompt_explains_blocking_and_preserves_legacy_prompt() {
        let current =
            action_prompt(&json!({"controller_checkpoint": true, "prompt_revision": 2})).unwrap();
        assert!(current.contains("If blocked, leave the checkout unchanged"));
        assert!(current.contains("select a declared route"));
        let legacy = action_prompt(&json!({"controller_checkpoint": true})).unwrap();
        assert!(legacy.contains("Leave any other new or ignored files outside the checkout"));
    }
}
