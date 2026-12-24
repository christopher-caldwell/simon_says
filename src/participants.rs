//! Independent investigations: one stage, several assigned participants, no coordinator.
//! Each assignment is an ordinary one-stage run with its own worktree, session and action
//! records, started from the parent's accepted revision. The parent only collects reports.
use crate::{
    controller,
    git::Worktree,
    provider::CancelWatch,
    routing::{Approval, SessionRef, Status, Submission, Transition},
    store::{RunRecord, RunStore},
    Snapshot, SubmissionApproval, Workflow,
};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

/// Directory holding every assignment's runs, relative to the parent run directory.
pub(crate) const DIR: &str = "participants";

struct Assignment<'a> {
    id: &'a str,
    role: &'a str,
    /// Shared revision every participant starts from.
    base: &'a str,
    source: &'a Path,
    root: &'a Path,
    snapshot: &'a Snapshot,
    workflow: &'a Workflow,
    stage: &'a str,
    prep: Option<&'a Transition>,
    cancel: &'a CancelWatch,
    conversation: Option<bool>,
    earlier_session: Option<SessionRef>,
}

impl Assignment<'_> {
    /// Attempt 1 is `<id>`; a retry is `<id>.<n>`. Earlier attempts are kept as evidence.
    fn dir(&self, attempt: u32) -> PathBuf {
        if attempt == 1 {
            self.root.join(self.id)
        } else {
            self.root.join(format!("{}.{attempt}", self.id))
        }
    }
    fn latest(&self) -> u32 {
        let mut attempt = 1;
        while self.dir(attempt + 1).exists() {
            attempt += 1;
        }
        attempt
    }
    fn max_attempts(&self) -> Option<u32> {
        self.workflow.stages[self.stage].max_attempts
    }
    /// Dispatches recorded by the attempts before this one. Superseded attempts cannot be
    /// reset, so these counts are final.
    fn spent_before(&self, attempt: u32) -> Result<u32> {
        (1..attempt).try_fold(0u32, |sum, earlier| {
            let record = RunStore::read_verified(&self.dir(earlier))?.0;
            sum.checked_add(record.state.stage_attempts)
                .context("dispatch count overflow")
        })
    }
    fn expected(&self, attempt: u32) -> Result<Snapshot> {
        // Every dispatch, automatic or after a manual reset, spends the author's one limit.
        let remaining = match self.max_attempts() {
            Some(max) => Some(
                max.checked_sub(self.spent_before(attempt)?)
                    .filter(|left| *left > 0)
                    .context("no attempts remain for a retry")?,
            ),
            None => None,
        };
        self.snapshot
            .participant(self.workflow, self.stage, self.role, remaining)
    }
    /// The attempt's record, only if it is exactly the assignment this parent made.
    fn read(&self, attempt: u32) -> Result<RunRecord> {
        let dir = self.dir(attempt);
        let (record, snapshot) = RunStore::read_verified(&dir)?;
        ensure!(
            record.state.status != Status::Initializing,
            "initialization was interrupted; inspect it and use recover-init on {}",
            dir.display()
        );
        ensure!(
            Some(record.run_id.as_str()) == dir.file_name().and_then(|n| n.to_str())
                && snapshot.sha256 == self.expected(attempt)?.sha256
                && record.worktree["baseline"] == self.base
                && record.worktree["source"] == json!(self.source)
                && record.worktree["run_dir"] == json!(dir),
            "run at {} does not match its assignment, workflow or starting revision",
            dir.display()
        );
        Ok(record)
    }
    fn create(&self, attempt: u32) -> Result<()> {
        controller::initialize_snapshot(&self.expected(attempt)?, self.source, &self.dir(attempt))
    }
    /// Before a dispatch, apply the run's question setting. An undispatched attempt also gets
    /// the previous stage's result and this participant's session from an earlier visit.
    fn hand_over(&self, attempt: u32) -> Result<()> {
        let store = RunStore::open(&self.dir(attempt))?;
        let (mut record, _) = store.load()?;
        if let Some(enabled) = self.conversation {
            record.state.conversation = Some(enabled);
        }
        if record.next_action == 0 {
            record.state.last_transition = self.prep.cloned();
            if let Some(session) = &self.earlier_session {
                record
                    .state
                    .sessions
                    .insert(self.role.to_owned(), session.clone());
            }
        }
        store.save(&record)
    }
    /// Keep an ongoing conversation in its assignment. Otherwise retry from the shared
    /// revision in a fresh worktree. Both spend the same per-participant budget.
    fn retry(&self, attempt: u32, record: &RunRecord) -> Result<()> {
        let dir = self.dir(attempt);
        let spent = self
            .spent_before(attempt)?
            .saturating_add(record.state.stage_attempts);
        ensure!(
            self.max_attempts().is_some_and(|max| spent < max),
            "failed with no retry left ({}); inspect {}",
            record.state.stop_reason.as_deref().unwrap_or("unknown"),
            dir.display()
        );
        let store = RunStore::open(&dir)?;
        let (mut retired, _) = store.load()?;
        ensure!(
            retired.state.status == record.state.status
                && retired.state.action_id == record.state.action_id
                && retired.state.rejected_action == record.state.rejected_action,
            "participant changed before retry; inspect {}",
            dir.display()
        );
        if !retired.state.clarifications.is_empty() || !retired.state.prior_submissions.is_empty() {
            let checkout: Worktree = serde_json::from_value(retired.worktree.clone())?;
            let state = &mut retired.state;
            checkout.verify_held(&state.accepted_commit, self.base)?;
            // As after a block, edits are unfinished until a later valid completion.
            // Never resume a provider turn whose response was rejected.
            state.unfinished_work = checkout.has_changes()?;
            state.sessions.remove(self.role);
            if self.workflow.roles[self.role].kind == "agent" {
                state.session_fallback = Some("fresh session after a rejected action".into());
            }
            state.continuing = false;
            state.status = Status::Ready;
            state.action_id = None;
            state.retry_of = state.rejected_action.take();
            state.stop_reason = None;
            store.save(&retired)?;
            store.append_event(
                "participant_retry",
                json!({"rejected_action": record.state.action_id}),
            );
            return Ok(());
        }
        retired.state.status = Status::Stopped;
        retired.state.stop_reason = Some(controller::SUPERSEDED_REASON.into());
        store.save(&retired)?;
        self.create(attempt + 1)
    }
    /// Drive this assignment until it completes, asks the operator, or needs recovery.
    fn drive(&self) -> Result<Option<RunRecord>> {
        loop {
            ensure!(!self.cancel.requested(), "cancellation requested");
            let attempt = self.latest();
            let dir = self.dir(attempt);
            let record = self.read(attempt)?;
            let inspect = dir.display();
            match record.state.status {
                Status::Complete => return Ok(Some(record)),
                Status::AwaitingClarification => return Ok(None),
                Status::Ready => {
                    self.hand_over(attempt)?;
                    if let Err(error) = controller::execute(&dir) {
                        // A recorded failure is handled on the next pass.
                        ensure!(
                            RunStore::read_status(&dir)?.state.status != Status::Ready,
                            "could not run {inspect}: {error:#}"
                        );
                    }
                }
                Status::Running => {
                    ensure!(
                        !RunStore::lock_is_held(&dir)?,
                        "another controller is running {inspect}"
                    );
                    // Only an explicit rejection is replayed. Timeouts, lost controllers,
                    // failed corrections and checkout errors leave effects uncertain.
                    ensure!(
                        record.state.rejected_action.is_some()
                            && record.state.rejected_action == record.state.action_id,
                        "action was interrupted and may have had effects ({}); reconcile it, then reset {inspect}",
                        record.state.stop_reason.as_deref().unwrap_or("no recorded reason")
                    );
                    self.retry(attempt, &record)?;
                }
                // A controller ended between retiring an attempt and creating its retry.
                Status::Stopped
                    if record.state.stop_reason.as_deref()
                        == Some(controller::SUPERSEDED_REASON) =>
                {
                    self.retry(attempt, &record)?;
                }
                status => anyhow::bail!(
                    "{status:?}: {}; inspect {inspect}",
                    record
                        .state
                        .stop_reason
                        .as_deref()
                        .unwrap_or("no recorded reason")
                ),
            }
        }
    }
}

/// The report a completed participant run currently submits.
fn submission(
    workflow: &Workflow,
    id: &str,
    role_name: &str,
    dir: PathBuf,
    child: RunRecord,
) -> Result<Submission> {
    let role = workflow.roles.get(role_name).context("role not found")?;
    Ok(Submission {
        participant: id.to_owned(),
        role: role_name.to_owned(),
        model: role.model.clone(),
        effort: role.effort.clone(),
        commit: child.state.accepted_commit,
        run_dir: dir,
        report: child
            .state
            .last_transition
            .and_then(|t| t.report)
            .context("completed participant lacks its report")?,
        revision: child.state.prior_submissions.len() + 1,
        session_fallback: child.state.session_fallback,
    })
}

/// What an approval binds: this run, frozen workflow and stage visit, and the exact
/// submissions (revision, checkpoint and report). Replacing any of them changes it.
fn approval_id(parent: &RunRecord, submissions: &[Submission]) -> Result<String> {
    let bound = serde_json::to_vec(&(
        &parent.run_id,
        &parent.snapshot_digest,
        &parent.state.stage,
        parent.state.stage_transitions,
        submissions,
    ))?;
    Ok(format!("sub-{:x}", Sha256::digest(bound)))
}
fn approval_of<'a>(approvals: &'a [Approval], id: &str) -> Option<&'a Approval> {
    approvals.iter().find(|a| a.approval_id == id)
}
fn new_approval(
    parent: &RunRecord,
    id: String,
    commit: &str,
    note: Option<String>,
) -> Result<Approval> {
    Ok(Approval {
        approval_id: id,
        review_action: parent.state.action_id.clone().context("action missing")?,
        stage: parent.state.stage.clone(),
        commit: commit.to_owned(),
        snapshot_digest: parent.snapshot_digest.clone(),
        approved_at_unix: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs(),
        note,
    })
}

fn open_stage(run_dir: &Path) -> Result<(RunRecord, Workflow)> {
    let (record, snapshot) = RunStore::read_verified(run_dir)?;
    let workflow: Workflow = toml::from_str(&snapshot.template)?;
    ensure!(
        record.state.status != Status::Complete
            && workflow
                .stages
                .get(&record.state.stage)
                .is_some_and(|s| !s.participants.is_empty()),
        "the run has no open participant stage"
    );
    Ok((record, workflow))
}

/// The submissions of the open participant stage as they arrive, with the ID each
/// approval needs. Reads only.
pub fn submissions(run_dir: &Path) -> Result<Value> {
    let (parent, workflow) = open_stage(run_dir)?;
    let run_dir = run_dir.canonicalize()?;
    let stage = &workflow.stages[&parent.state.stage];
    let (mut current, mut listed, mut pending) = (Vec::new(), Vec::new(), Vec::new());
    for (id, role) in &stage.participants {
        let dir = latest_run(
            &run_dir,
            &parent.state.stage,
            parent.state.stage_transitions,
            id,
        );
        let child = match &dir {
            Some(dir) => Some(RunStore::read_verified(dir)?.0),
            None => None,
        };
        match (dir, child) {
            (Some(dir), Some(child)) if child.state.status == Status::Complete => {
                let approvals = child.state.approvals.clone();
                let found = submission(&workflow, id, role, dir, child)?;
                let mut value = serde_json::to_value(&found)?;
                if stage.approval == Some(SubmissionApproval::Individual) {
                    let key = approval_id(&parent, std::slice::from_ref(&found))?;
                    value["approved"] = json!(approval_of(&approvals, &key).is_some());
                    value["approval_id"] = json!(key);
                }
                listed.push(value);
                current.push(found);
            }
            (_, child) => pending.push(json!({"participant": id,
                "status": child.map(|c| c.state.status)})),
        }
    }
    let mut view = json!({"stage": parent.state.stage, "approval": stage.approval,
        "submissions": listed, "pending": pending});
    if stage.approval == Some(SubmissionApproval::Group)
        && current.len() == stage.participants.len()
    {
        let key = approval_id(&parent, &current)?;
        view["group"] = json!({"approved": approval_of(&parent.state.approvals, &key).is_some(),
            "approval_id": key});
    }
    Ok(view)
}

/// Record the operator's approval of exactly the submissions `expected` names: one
/// participant's, or the whole group. Runs nothing; `resume` advances.
pub fn approve(
    run_dir: &Path,
    participant: Option<&str>,
    expected: &str,
    note: Option<String>,
) -> Result<()> {
    ensure!(
        note.as_ref().is_none_or(|n| n.len() <= 4096),
        "approval note exceeds 4096 bytes"
    );
    let (_, workflow) = open_stage(run_dir)?;
    let stale = "approval ID does not match the current submission (replaced or not this run); inspect `submissions` again; nothing recorded";
    if let Some(id) = participant {
        // Locks only that participant, so reports can be approved while others still run.
        let held = crate::conversation::submitted(run_dir, id)?;
        let stage = &workflow.stages[&held.parent.state.stage];
        ensure!(
            stage.approval == Some(SubmissionApproval::Individual),
            "this stage does not take individual approvals"
        );
        let dir = held.store.root().to_path_buf();
        let role = stage.participants.get(id).context("unknown participant")?;
        let mut record = held.record;
        let found = submission(&workflow, id, role, dir, record.clone())?;
        let commit = found.commit.clone();
        ensure!(approval_id(&held.parent, &[found])? == expected, "{stale}");
        if approval_of(&record.state.approvals, expected).is_none() {
            let approval = new_approval(&held.parent, expected.to_owned(), &commit, note)?;
            record.state.approvals.push(approval);
            held.store.save(&record)?;
            held.store
                .append_event("submission_approved", json!({"approval_id": expected}));
        }
        return Ok(());
    }
    let store = RunStore::open(run_dir)?;
    let (mut parent, _) = store.load()?;
    let stage = &workflow.stages[&parent.state.stage];
    ensure!(
        stage.approval == Some(SubmissionApproval::Group),
        "this stage does not take a group approval; name a participant if it takes individual ones"
    );
    ensure!(
        parent.state.status == Status::AwaitingParticipants,
        "a group approval needs every submission and a paused run (status {:?})",
        parent.state.status
    );
    let mut held = Vec::new();
    let mut current = Vec::new();
    for (id, role) in &stage.participants {
        // Reads the parent, which this command holds, and locks only the child.
        let child = crate::conversation::submitted(run_dir, id)?;
        let dir = child.store.root().to_path_buf();
        held.push(child.store);
        current.push(submission(&workflow, id, role, dir, child.record)?);
    }
    ensure!(approval_id(&parent, &current)? == expected, "{stale}");
    if approval_of(&parent.state.approvals, expected).is_none() {
        let approval = new_approval(
            &parent,
            expected.to_owned(),
            &parent.state.accepted_commit,
            note,
        )?;
        parent.state.approvals.push(approval);
        store.save(&parent)?;
        store.append_event("submissions_approved", json!({"approval_id": expected}));
    }
    Ok(())
}

/// Publish the collected reports whole or not at all. A controller that ended after
/// publishing but before saving the run finds the same evidence and carries on.
fn publish(path: &Path, submissions: &[Submission]) -> Result<()> {
    let body = serde_json::to_vec_pretty(submissions)?;
    let dir = path.parent().context("outcome has no directory")?;
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    std::io::Write::write_all(&mut temp, &body)?;
    temp.as_file().sync_all()?;
    match temp.persist_noclobber(path) {
        Ok(_) => fs::File::open(dir)?.sync_all()?,
        Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => ensure!(
            crate::store::read_regular(path)? == body,
            "recorded collection {} differs from the participants' current results; inspect both, then reset this run",
            path.display()
        ),
        Err(e) => return Err(e.error.into()),
    }
    Ok(())
}

/// An answer or requested revision made this waiting or finished participant runnable.
fn reopened(a: &Assignment) -> bool {
    let dir = a.dir(a.latest());
    // The lock is probed only once the run reads Ready, when its command is finishing.
    RunStore::read_status(&dir).is_ok_and(|r| r.state.status == Status::Ready)
        && RunStore::lock_is_held(&dir).is_ok_and(|held| !held)
}

/// Drive every assignment until none is executing. One that the operator reopens starts
/// again at once, whatever its siblings are doing. Waiting costs no provider calls.
fn drive_all(
    assignments: &[Assignment],
    mut created: Vec<Result<()>>,
    cancel: &CancelWatch,
) -> Vec<Result<Option<RunRecord>>> {
    created.resize_with(assignments.len(), || Ok(()));
    std::thread::scope(|scope| {
        let mut threads: Vec<_> = assignments
            .iter()
            .zip(created)
            .map(|(a, created)| {
                Some(scope.spawn(move || {
                    created.context("could not create its worktree")?;
                    a.drive()
                }))
            })
            .collect();
        let mut results: Vec<Result<Option<RunRecord>>> =
            assignments.iter().map(|_| Ok(None)).collect();
        loop {
            let cancelled = cancel.requested();
            let mut executing = false;
            for ((a, thread), result) in assignments.iter().zip(&mut threads).zip(&mut results) {
                if let Some(finished) = thread.take_if(|t| t.is_finished()) {
                    *result = finished
                        .join()
                        .unwrap_or_else(|_| Err(anyhow::anyhow!("participant thread panicked")));
                }
                // A failed assignment waits for explicit recovery.
                if thread.is_none() && !cancelled && result.is_ok() && reopened(a) {
                    *thread = Some(scope.spawn(move || a.drive()));
                }
                if thread.is_none() {
                    continue;
                }
                executing = true;
                if cancelled {
                    let dir = a.dir(a.latest());
                    if let Ok(child) = RunStore::read_status(&dir) {
                        if let Some(id) = child.state.action_id {
                            // Fails harmlessly once that action has finished.
                            let _ = controller::request_cancel(&dir, &id);
                        }
                    }
                }
            }
            if !executing {
                break results;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    })
}

/// The newest attempt directory of one participant in one stage visit.
pub(crate) fn latest_run(run_dir: &Path, stage: &str, visit: u32, id: &str) -> Option<PathBuf> {
    let root = run_dir.join(DIR).join(format!("{stage}-v{visit}"));
    let mut dir = Some(root.join(id)).filter(|d| d.exists())?;
    let mut attempt = 2;
    while root.join(format!("{id}.{attempt}")).exists() {
        dir = root.join(format!("{id}.{attempt}"));
        attempt += 1;
    }
    Some(dir)
}
fn earlier_session(
    run_dir: &Path,
    stage: &str,
    visit: u32,
    id: &str,
    role: &str,
) -> Option<SessionRef> {
    let dir = (0..visit)
        .rev()
        .find_map(|v| latest_run(run_dir, stage, v, id))?;
    RunStore::read_verified(&dir)
        .ok()?
        .0
        .state
        .sessions
        .get(role)
        .cloned()
}
/// The participant run whose pending question has this request ID, if `run_dir` is the parent.
pub(crate) fn asking(run_dir: &Path, request_id: &str) -> Result<Option<PathBuf>> {
    let (record, snapshot) = RunStore::read_verified(run_dir)?;
    let workflow: Workflow = toml::from_str(&snapshot.template)?;
    let Some(stage) = workflow.stages.get(&record.state.stage) else {
        return Ok(None);
    };
    for id in stage.participants.keys() {
        let Some(dir) = latest_run(
            run_dir,
            &record.state.stage,
            record.state.stage_transitions,
            id,
        ) else {
            continue;
        };
        if RunStore::read_status(&dir)?
            .state
            .pending_clarification
            .is_some_and(|p| p.request_id == request_id)
        {
            return Ok(Some(dir));
        }
    }
    Ok(None)
}

/// What to do after answering or revising. A controller already running the participant
/// stage picks the change up itself.
pub fn resume_guidance(run_dir: &Path) -> String {
    // `run_dir` may be one participant's own run inside its parent.
    let parent = run_dir.canonicalize().ok().and_then(|dir| {
        let participants = dir.parent()?.parent()?;
        (participants.file_name()? == DIR).then(|| participants.parent().map(Path::to_path_buf))?
    });
    let root = parent.as_deref().unwrap_or(run_dir);
    let r = root.display();
    if RunStore::lock_is_held(root).is_ok_and(|held| held) {
        format!("a controller is still running {r} and picks this up; follow with simon-says watch {r}, and run simon-says resume {r} only if it ends still paused")
    } else {
        format!("simon-says resume {r}")
    }
}

/// Run the current participant stage. On entry the parent is Ready, or Running because an
/// earlier controller ended while its participants still held all the execution state.
pub(crate) fn run(
    store: &RunStore,
    record: &mut RunRecord,
    snapshot: &Snapshot,
    workflow: &Workflow,
    worktree: &Worktree,
) -> Result<()> {
    let stage_name = record.state.stage.clone();
    let stage = &workflow.stages[&stage_name];
    let base = record.state.accepted_commit.clone();
    if record.state.status == Status::Ready {
        if let Some(reason) = record
            .state
            .transition_block_reason(workflow, &stage.on_pass)
        {
            record.state.status = Status::Stopped;
            record.state.stop_reason = Some(reason.into());
            return store.save(record);
        }
    }
    if record.state.status == Status::AwaitingParticipants {
        record.state.status = Status::Running;
        store.save(record)?;
    }
    worktree.verify_candidate(&base, &base)?;
    crate::artifact::frozen_paths(
        &worktree.path,
        &worktree.baseline,
        &base,
        &workflow.frozen_project_files,
    )?;
    let relative = format!("{DIR}/{stage_name}-v{}", record.state.stage_transitions);
    let root = store.root().join(&relative);
    fs::create_dir_all(&root)?;
    if record.state.status == Status::Ready {
        let mut action_id;
        loop {
            action_id = format!("action-{}", record.next_action);
            if !store.root().join("actions").join(&action_id).exists() {
                break;
            }
            record.next_action = record.next_action.checked_add(1).context("action limit")?;
        }
        store.prepare_action(record, &action_id)?;
        let assigned: Vec<Value> = stage
            .participants
            .iter()
            .map(|(id, role)| json!({"participant": id, "role": role}))
            .collect();
        let packet = json!({"schema_version": 1, "run_id": record.run_id, "action_id": action_id,
            "template_digest": snapshot.sha256, "stage": stage_name, "gate": "worker",
            "baseline_commit": base, "participants": assigned, "participants_dir": relative});
        store.begin(record, &packet, &json!({"adapter": "participants"}))?;
    }
    let action_id = record.state.action_id.clone().context("action missing")?;
    let action_dir = store.root().join("actions").join(&action_id);
    let cancel = CancelWatch {
        path: action_dir.join(crate::provider::CANCEL_REQUEST),
        run_id: record.run_id.clone(),
        action_id: action_id.clone(),
        snapshot_digest: snapshot.sha256.clone(),
    };
    let visit = record.state.stage_transitions;
    let prep = record.state.last_transition.clone();
    let conversation = record.state.conversation;
    let assignments: Vec<Assignment> = stage
        .participants
        .iter()
        .map(|(id, role)| Assignment {
            id,
            role,
            base: &base,
            source: &worktree.path,
            root: &root,
            snapshot,
            workflow,
            stage: &stage_name,
            prep: prep.as_ref(),
            cancel: &cancel,
            conversation,
            earlier_session: earlier_session(store.root(), &stage_name, visit, id, role),
        })
        .collect();
    // Worktrees are added one at a time; only the roles run concurrently.
    let mut created: Vec<Result<()>> = assignments
        .iter()
        .map(|a| {
            if a.dir(1).exists() || cancel.requested() {
                Ok(())
            } else {
                a.create(1)
            }
        })
        .collect();
    loop {
        let results = drive_all(&assignments, std::mem::take(&mut created), &cancel);
        let mut problems = Vec::new();
        for (a, result) in assignments.iter().zip(&results) {
            if let Err(error) = result {
                problems.push(format!("{}: {error:#}", a.id));
            }
        }
        worktree.verify_candidate(&base, &base)?;
        if cancel.requested() {
            record.state.status = Status::Stopped;
            record.state.stop_reason = Some(
                "cancelled by operator; completed participants are kept, inspect the others before recovery"
                    .into(),
            );
            break;
        }
        if !problems.is_empty() {
            record.state.status = Status::Stopped;
            record.state.stop_reason =
                Some(format!("participants incomplete: {}", problems.join("; ")));
            break;
        }
        // Hold every participant's run while reading and saving, so that no answer, discussion
        // or revision lands between what is collected and the advance.
        let mut locks = Vec::new();
        let mut submissions = Vec::new();
        let mut child_approvals = Vec::new();
        let (mut waiting, mut runnable) = (false, false);
        for a in &assignments {
            let dir = a.dir(a.latest());
            let Ok(lock) = RunStore::open(&dir) else {
                waiting = true;
                continue;
            };
            let child = lock.load()?.0;
            locks.push(lock);
            match child.state.status {
                Status::Complete => {
                    child_approvals.push(child.state.approvals.clone());
                    submissions.push(submission(workflow, a.id, a.role, dir, child)?);
                }
                Status::Ready => runnable = true,
                _ => waiting = true,
            }
        }
        if runnable {
            // Answered or reopened while the others were still working.
            continue;
        }
        // Approvals that cover exactly what was just collected, or none if any is missing.
        let covering = match stage.approval {
            _ if waiting => None,
            None => Some(Vec::new()),
            Some(SubmissionApproval::Group) => {
                let key = approval_id(record, &submissions)?;
                approval_of(&record.state.approvals, &key).map(|_| Vec::new())
            }
            Some(SubmissionApproval::Individual) => {
                let mut found = Vec::new();
                for (one, approvals) in submissions.iter().zip(&child_approvals) {
                    let key = approval_id(record, std::slice::from_ref(one))?;
                    found.extend(approval_of(approvals, &key).cloned());
                }
                (found.len() == submissions.len()).then_some(found)
            }
        };
        if covering.is_none() {
            record.state.status = Status::AwaitingParticipants;
            record.state.stop_reason = None;
        } else if let Err(error) = publish(&action_dir.join("outcome.json"), &submissions) {
            record.state.status = Status::Stopped;
            record.state.stop_reason = Some(format!("{error:#}"));
        } else {
            record.state.approvals.extend(covering.unwrap_or_default());
            record.state.collect(workflow, &action_id, submissions)?;
        }
        store.save(record)?;
        drop(locks);
        break;
    }
    drop(assignments);
    store.save(record)?;
    store.append_event(
        "participants_collected",
        json!({"action_id": action_id, "status_after": record.state.status,
               "stage_after": record.state.stage, "stop_reason": record.state.stop_reason}),
    );
    Ok(())
}
