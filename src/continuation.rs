//! Linked continuation: a new, independent run that starts from a parent's verified accepted
//! checkpoint and selected structured evidence, under a revised frozen workflow.
//!
//! Nothing here changes the parent. Preview is read-only. Creation verifies the parent's
//! trusted accepted state, re-reads evidence from Git objects, binds the lineage into the
//! successor's snapshot digest, and then uses the ordinary initialization path. No stage
//! completion, approval, session, candidate or report is inherited.
use crate::{
    artifact, controller,
    git::{InitializationIntent, Worktree},
    routing::Status,
    store::{RunRecord, RunStore},
    EvidenceBinding, Lineage, Snapshot, Workflow,
};
use anyhow::{bail, ensure, Context, Result};
use serde::Serialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

/// What the operator asks for; identical for preview and create.
pub struct Request<'a> {
    pub parent: &'a Path,
    pub template: &'a Path,
    pub checkpoint: &'a str,
    pub evidence: &'a [String],
    pub reason: &'a str,
}
/// Values copied from a preview. Any difference refuses creation.
pub struct Expected<'a> {
    pub parent_run_id: &'a str,
    pub parent_digest: &'a str,
    pub successor_digest: &'a str,
    pub plan_digest: &'a str,
}
#[derive(Debug, Serialize)]
pub struct Plan {
    pub parent_run_id: String,
    pub parent_run_dir: PathBuf,
    pub parent_snapshot_digest: String,
    pub parent_workflow: String,
    pub parent_status: Status,
    pub parent_stage: String,
    pub checkpoint: String,
    pub reason: String,
    pub successor_workflow: String,
    pub successor_snapshot_digest: String,
    pub start_stage: String,
    pub context_sha256: Option<String>,
    pub evidence: Vec<EvidenceBinding>,
    pub reused: Vec<String>,
    pub not_inherited: Vec<String>,
    pub will_execute_again: Vec<String>,
    /// Parent actions recorded after the accepted checkpoint; their effects are not reused
    /// and are not reconciled by Simon.
    pub unreconciled_parent_actions: Vec<String>,
    pub unaccepted_parent_candidate: Option<String>,
    pub parent_stop_reason: Option<String>,
    /// Digest of everything an operator must affirm unchanged.
    pub plan_digest: String,
    #[serde(skip)]
    snapshot: Snapshot,
    #[serde(skip)]
    source: PathBuf,
    #[serde(skip)]
    parent_root: PathBuf,
}

fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn action_number(name: &str) -> Option<u64> {
    name.strip_prefix("action-")?.parse().ok()
}

/// Read-only preview. Refuses when a process holds the parent's run lock.
pub fn preview(request: &Request) -> Result<Plan> {
    ensure!(
        !RunStore::lock_is_held(request.parent)?,
        "parent run is open by another process (active or being recovered); stop or finish it first"
    );
    let (record, snapshot) = RunStore::read_verified(request.parent)?;
    build_plan(request, &record, &snapshot)
}

fn build_plan(request: &Request, record: &RunRecord, parent: &Snapshot) -> Result<Plan> {
    let root = request
        .parent
        .canonicalize()
        .context("parent run directory not found")?;
    let reason = request.reason.trim();
    ensure!(
        !reason.is_empty() && reason.len() <= 2048 && !reason.chars().any(char::is_control),
        "an explicit reason of at most 2048 bytes without control characters is required"
    );
    let successor = Snapshot::create(request.template)?;
    let workflow: Workflow = toml::from_str(&successor.template)?;
    let contract = workflow
        .continuation
        .as_ref()
        .context("revised workflow has no [continuation] reuse contract")?;
    // The successor checkout is the parent's complete accepted baseline, including every
    // declared file. Selecting only part of the contract would leave the others in that
    // checkout unvalidated, so the full declared set must be selected, in any order.
    let selected: BTreeSet<&String> = request.evidence.iter().collect();
    ensure!(
        selected.len() == request.evidence.len(),
        "an evidence id was selected twice"
    );
    let declared: BTreeSet<&String> = contract.reuse.iter().map(|e| &e.id).collect();
    ensure!(
        selected == declared,
        "select exactly the full declared evidence set {declared:?}; the successor checkout contains the whole accepted baseline, so no declared input may be left unvalidated (selected {selected:?})"
    );
    ensure!(
        contract.reuse.iter().any(|e| e.target_stage == workflow.start),
        "the contract must reuse at least one evidence file for the start stage {:?}, which receives it in its first action",
        workflow.start
    );
    let parent_workflow: Workflow = toml::from_str(&parent.template)?;
    ensure!(
        parent_workflow.name == contract.parent_workflow,
        "parent workflow {:?} is not the parent_workflow {:?} named by the contract",
        parent_workflow.name,
        contract.parent_workflow
    );
    let state = &record.state;
    ensure!(
        root.file_name().and_then(|n| n.to_str()) == Some(record.run_id.as_str()),
        "parent run id does not match its directory"
    );
    match state.status {
        Status::Stopped | Status::Ready => {}
        Status::Complete => bail!("parent run is complete; continuation needs a stopped or ready parent"),
        Status::AwaitingApproval => bail!("parent awaits approval; approve or leave it, but a pending approval is never inherited, so resolve it first"),
        other => bail!("parent status {other:?} is active or uncertain; reconcile it first (reset or recover-init) and retry"),
    }
    ensure!(
        state.pending_approval.is_none(),
        "parent has a pending approval, which is never inherited"
    );
    let worktree: Worktree = serde_json::from_value(record.worktree.clone())
        .context("parent worktree record is missing or invalid")?;
    ensure!(
        worktree.run_dir == root,
        "parent worktree does not belong to the parent run directory"
    );
    ensure!(
        request.checkpoint == state.accepted_commit,
        "checkpoint {} is not the parent's accepted checkpoint {}; candidates, HEAD and other commits are never inherited",
        request.checkpoint,
        state.accepted_commit
    );
    worktree
        .verify_accepted_commit(request.checkpoint)
        .context("accepted checkpoint is not an intact descendant of the parent baseline")?;
    let transition = state
        .last_transition
        .as_ref()
        .filter(|t| t.reviewed_commit == request.checkpoint && t.to_stage == state.stage)
        .context("parent has no accepted transition that produced this checkpoint")?;
    let mut bindings = Vec::new();
    // Bind in frozen contract order so CLI flag order cannot change the plan digest.
    for entry in &contract.reuse {
        let id = &entry.id;
        ensure!(
            transition.from_stage == entry.source_stage,
            "evidence {id}: the parent's accepted checkpoint was produced by stage {:?}, not {:?}",
            transition.from_stage,
            entry.source_stage
        );
        let source = parent_workflow
            .stages
            .get(&entry.source_stage)
            .with_context(|| {
                format!("evidence {id}: parent has no stage {}", entry.source_stage)
            })?;
        ensure!(
            source.outputs.contains(&entry.path),
            "evidence {id}: {} is not a declared output of parent stage {}",
            entry.path,
            entry.source_stage
        );
        let parent_schema = source
            .output_schema
            .as_ref()
            .and_then(|name| parent.files.get(name))
            .with_context(|| format!("evidence {id}: parent stage declares no output schema"))?;
        let schema = successor
            .files
            .get(&entry.schema)
            .context("frozen schema missing")?;
        ensure!(
            parent_schema == schema,
            "evidence {id}: the contract schema differs from the parent's output schema; incompatible"
        );
        if source.approval_required {
            ensure!(
                state.approvals.iter().any(|a| a.stage == entry.source_stage
                    && a.review_action == transition.review_action
                    && a.commit == request.checkpoint
                    && a.snapshot_digest == record.snapshot_digest),
                "evidence {id}: parent stage {} requires approval, which was never recorded for this checkpoint and review action",
                entry.source_stage
            );
        }
        let (mode, blob_oid, bytes) =
            artifact::evidence_blob(&worktree.source, request.checkpoint, &entry.path)?;
        artifact::validate_json(schema, &bytes, &format!("evidence {id}"))?;
        bindings.push(EvidenceBinding {
            id: entry.id.clone(),
            source_stage: entry.source_stage.clone(),
            target_stage: entry.target_stage.clone(),
            path: entry.path.clone(),
            schema: entry.schema.clone(),
            mode,
            blob_oid,
            sha256: sha256(&bytes),
            bytes: bytes.len() as u64,
        });
    }
    let lineage = Lineage {
        schema_version: 1,
        parent_run_id: record.run_id.clone(),
        parent_run_dir: root.clone(),
        parent_snapshot_digest: record.snapshot_digest.clone(),
        parent_workflow: parent_workflow.name.clone(),
        checkpoint: request.checkpoint.to_owned(),
        reason: reason.to_owned(),
        context_sha256: parent.run_context.as_ref().map(|c| sha256(c.as_bytes())),
        evidence: bindings.clone(),
    };
    let snapshot = successor.with_lineage(parent.run_context.clone(), lineage.clone());
    let accepting = transition
        .review_action
        .strip_prefix("action-")
        .and_then(|n| n.parse::<u64>().ok());
    let mut later: Vec<(u64, String)> = fs::read_dir(root.join("actions"))
        .map(|entries| {
            entries
                .flatten()
                .filter_map(|e| e.file_name().to_str().map(str::to_owned))
                .filter_map(|n| action_number(&n).map(|k| (k, n)))
                .filter(|(k, _)| accepting.is_none_or(|a| *k > a))
                .collect()
        })
        .unwrap_or_default();
    later.sort();
    let later: Vec<String> = later.into_iter().map(|(_, n)| n).collect();
    let plan_digest = sha256(&serde_json::to_vec(&json!({
        "lineage": lineage,
        "successor_snapshot_digest": snapshot.sha256,
        "parent_state_sha256": sha256(&serde_json::to_vec(state)?),
        "source": worktree.source,
        "parent_run_dir": root,
        "next_action": record.next_action,
        "unreconciled_parent_actions": later,
    }))?);
    Ok(Plan {
        parent_run_id: record.run_id.clone(),
        parent_run_dir: root.clone(),
        parent_snapshot_digest: record.snapshot_digest.clone(),
        parent_workflow: parent_workflow.name,
        parent_status: state.status,
        parent_stage: state.stage.clone(),
        checkpoint: request.checkpoint.to_owned(),
        reason: reason.to_owned(),
        successor_workflow: workflow.name.clone(),
        successor_snapshot_digest: snapshot.sha256.clone(),
        start_stage: workflow.start.clone(),
        context_sha256: lineage.context_sha256.clone(),
        reused: std::iter::once(format!(
            "accepted Git checkpoint {} as the new run's baseline",
            request.checkpoint
        ))
        .chain(std::iter::once("the parent's frozen run context, verbatim".to_owned()))
        .chain(bindings.iter().map(|b| {
            format!(
                "evidence {}: {} (blob {}, sha256 {}), validated against {}",
                b.id, b.path, b.blob_oid, b.sha256, b.schema
            )
        }))
        .collect(),
        not_inherited: vec![
            "stage completion, accepted transitions or the transition count".into(),
            "approvals and any pending approval".into(),
            "live provider sessions, action records, reports and feedback".into(),
            "candidate commits, dirty or ignored files, and any commit other than the accepted checkpoint".into(),
            "external effects: a Git checkpoint is not evidence a side effect happened exactly once".into(),
        ],
        will_execute_again: std::iter::once(format!(
            "start stage {:?}, then every stage the revised workflow routes to, with its normal review, approval and transition bounds",
            workflow.start
        ))
        .chain(workflow.stages.keys().map(|s| format!("stage {s}")))
        .collect(),
        unreconciled_parent_actions: later,
        unaccepted_parent_candidate: state.candidate_commit.clone(),
        parent_stop_reason: state.stop_reason.clone(),
        evidence: bindings,
        plan_digest,
        snapshot,
        source: worktree.source,
        parent_root: root,
    })
}

/// Verify everything again under the parent's exclusive lock, then persist the successor as
/// `initializing` with its checkout intent. Returns before any checkout, so a crash here is
/// recoverable with `recover-init`. The caller holds the parent lock.
fn reserve_locked(
    parent: &RunStore,
    request: &Request,
    run_dir: &Path,
    expected: &Expected,
    acknowledge_external_effects: bool,
) -> Result<RunStore> {
    ensure!(
        acknowledge_external_effects,
        "creating a continuation requires --acknowledge-external-effects after reconciling the parent's actions and external effects"
    );
    let (record, snapshot) = parent.load()?;
    let plan = build_plan(request, &record, &snapshot)?;
    for (name, expected, actual) in [
        ("parent run id", expected.parent_run_id, &plan.parent_run_id),
        (
            "parent workflow digest",
            expected.parent_digest,
            &plan.parent_snapshot_digest,
        ),
        (
            "successor workflow digest",
            expected.successor_digest,
            &plan.successor_snapshot_digest,
        ),
        ("plan digest", expected.plan_digest, &plan.plan_digest),
    ] {
        ensure!(
            expected == actual,
            "{name} differs from the previewed value (expected {expected}, now {actual}); preview again"
        );
    }
    check_destination_location(run_dir, &plan)?;
    check_destination(run_dir, &plan)?;
    let workflow: Workflow = toml::from_str(&plan.snapshot.template)?;
    let intent = InitializationIntent::capture_at(&plan.source, run_dir, Some(&plan.checkpoint))
        .context("continuation preflight failed before creating a run record; the source checkout must be clean")?;
    for path in &workflow.frozen_project_files {
        artifact::tracked_blob(&intent.source, &intent.baseline, path)
            .with_context(|| format!("frozen project file {path}"))?;
    }
    verify_initialization_binding(&plan.snapshot, &intent)?;
    let (store, _) =
        controller::reserve_initialization(run_dir, &plan.snapshot, &workflow, &intent)?;
    store.append_event(
        "continuation_reserved",
        json!({"parent_run_id": plan.parent_run_id, "parent_run_dir": plan.parent_root,
               "plan_digest": plan.plan_digest}),
    );
    Ok(store)
}

/// Resolve symlinks in every existing component, then append the missing tail.
fn resolve_destination(path: &Path) -> Result<PathBuf> {
    let mut tail = Vec::new();
    let mut current = path.to_path_buf();
    loop {
        if fs::symlink_metadata(&current).is_ok() {
            let mut resolved = current
                .canonicalize()
                .with_context(|| format!("destination {} cannot be resolved", path.display()))?;
            resolved.extend(tail.iter().rev());
            return Ok(resolved);
        }
        let name = current
            .file_name()
            .with_context(|| format!("destination {} has no resolvable parent", path.display()))?
            .to_owned();
        tail.push(name);
        current = current
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    }
}
/// The successor must be a separate directory, never inside the parent run (its worktree,
/// actions or records), and its basename becomes its run id, so it must be valid and distinct.
fn check_destination_location(run_dir: &Path, plan: &Plan) -> Result<()> {
    ensure!(
        run_dir
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| !n.is_empty() && n != plan.parent_run_id),
        "destination needs a valid UTF-8 final name that differs from the parent run id"
    );
    let resolved = resolve_destination(run_dir)?;
    ensure!(
        !resolved.starts_with(&plan.parent_root),
        "destination {} is inside the parent run {}; refusing before writing anything",
        run_dir.display(),
        plan.parent_root.display()
    );
    ensure!(
        !plan.parent_root.starts_with(&resolved),
        "destination {} contains the parent run",
        run_dir.display()
    );
    let name = resolved
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty() && *n != "." && *n != "..")
        .context("destination needs a valid UTF-8 final name, which becomes its run id")?;
    ensure!(
        name != plan.parent_run_id,
        "destination name {name:?} equals the parent run id; run ids are directory names and must differ"
    );
    Ok(())
}
/// A retry against an existing destination never replaces, rebinds or re-initializes it.
fn check_destination(run_dir: &Path, plan: &Plan) -> Result<()> {
    if fs::symlink_metadata(run_dir).is_err() {
        return Ok(());
    }
    match RunStore::read_verified(run_dir) {
        Ok((record, snapshot)) if snapshot.continuation == plan.snapshot.continuation
            && snapshot.sha256 == plan.successor_snapshot_digest =>
        {
            bail!(
                "this exact continuation already exists at {} with status {:?}; nothing was changed. Inspect it with `status`{}",
                run_dir.display(),
                record.state.status,
                if record.state.status == Status::Initializing {
                    " and finish it with `recover-init`"
                } else {
                    ""
                }
            )
        }
        Ok((_, snapshot)) => bail!(
            "destination {} already holds a different run (workflow digest {}); refusing to replace or rebind it",
            run_dir.display(),
            snapshot.sha256
        ),
        Err(_) => bail!(
            "destination {} already exists but is not an intact run record; refusing to use it",
            run_dir.display()
        ),
    }
}

/// Persist the successor as `initializing` and stop. This is the interruption point that
/// `recover-init` completes; production `create` continues straight into it.
pub fn reserve(
    request: &Request,
    run_dir: &Path,
    expected: &Expected,
    acknowledge_external_effects: bool,
) -> Result<RunStore> {
    let parent = RunStore::open(request.parent)
        .context("parent run is open by another process (active or being recovered)")?;
    reserve_locked(
        &parent,
        request,
        run_dir,
        expected,
        acknowledge_external_effects,
    )
}

/// Affirm and create the successor, leaving it `ready` at the new start stage. It does not run.
pub fn create(
    request: &Request,
    run_dir: &Path,
    expected: &Expected,
    acknowledge_external_effects: bool,
) -> Result<RunRecord> {
    let parent = RunStore::open(request.parent)
        .context("parent run is open by another process (active or being recovered)")?;
    let store = reserve_locked(
        &parent,
        request,
        run_dir,
        expected,
        acknowledge_external_effects,
    )?;
    controller::finish_reserved(&store)?;
    Ok(store.load()?.0)
}

/// A snapshot's lineage and its initialization intent must describe the same checkpoint, and
/// the bound evidence must still be exactly what was affirmed. Uses Git objects only.
pub(crate) fn verify_initialization_binding(
    snapshot: &Snapshot,
    intent: &InitializationIntent,
) -> Result<()> {
    let Some(lineage) = &snapshot.continuation else {
        ensure!(
            intent.source_head.is_none(),
            "initialization intent names a continuation checkpoint but the snapshot has no lineage"
        );
        return Ok(());
    };
    ensure!(
        intent.source_head.is_some() && lineage.checkpoint == intent.baseline,
        "continuation checkpoint does not match the initialization baseline"
    );
    for binding in &lineage.evidence {
        artifact::verified_evidence(&intent.source, &intent.baseline, binding)
            .with_context(|| format!("evidence {}", binding.id))?;
    }
    Ok(())
}

/// Give an action the verified evidence for its stage. Called for every action, so evidence
/// is re-read from the checkpoint each time; the frozen-file check separately pins it to the
/// baseline for the whole run.
pub(crate) fn extend_packet(
    packet: &mut serde_json::Value,
    snapshot: &Snapshot,
    repo: &Path,
    commit: &str,
    stage: &str,
) -> Result<()> {
    let Some(lineage) = &snapshot.continuation else {
        return Ok(());
    };
    let mut evidence = Vec::new();
    for binding in lineage.evidence.iter().filter(|b| b.target_stage == stage) {
        let bytes = artifact::verified_evidence(repo, commit, binding)?;
        evidence.push(
            json!({"id": binding.id, "path": binding.path, "sha256": binding.sha256,
            "content": String::from_utf8(bytes).context("evidence is not UTF-8")?}),
        );
    }
    packet["continuation"] = serde_json::to_value(lineage)?;
    packet["continuation_evidence"] = json!(evidence);
    Ok(())
}
