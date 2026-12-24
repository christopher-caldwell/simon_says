//! Deterministic stand-in for native agent roles (`run --agent-fixtures FILE`).
//!
//! The fixture file is frozen in the run snapshot. Fixture responses are served at the
//! existing provider boundary and then pass through the normal coordinator: envelope
//! checks, Git checkpoints, artifact validation, routing, attempt budgets and trace.
//! Ordinary `command` roles are not touched and still run for real.
use crate::{provider::InvocationOutcome, routing::Gate, Snapshot, Workflow};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{collections::BTreeMap, fs, path::Path, process::Command};

pub const MAX_FIXTURE_BYTES: u64 = 256 * 1024;
const MAX_RESPONSES: usize = 256;
const MAX_WRITE_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fixtures {
    pub schema_version: u32,
    /// Served in order, one per native agent action Simon dispatches in this run.
    pub responses: Vec<Entry>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub stage: String,
    pub gate: Gate,
    pub role: String,
    pub outcome: String,
    pub report: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<String>,
    /// Worker `complete` only: confined project paths and their full content. Simon's
    /// normal checkpoint then commits them.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub writes: BTreeMap<String, String>,
}
/// The exact fixture entry selected for one action, recorded in its `invocation.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FixtureCall {
    pub index: usize,
    pub fixtures_sha256: String,
    pub entry: Entry,
    /// Legacy stage `outputs`; when nonempty, the only paths a Worker fixture may write.
    pub allowed_writes: Vec<String>,
}

fn text_sha(text: &str) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

/// Validate a fixture file against the workflow. Unsupported modes are rejected here,
/// before any run exists.
pub fn parse(text: &str, workflow: &Workflow) -> Result<Fixtures> {
    let fx: Fixtures = serde_json::from_str(text).context("parse agent fixtures")?;
    ensure!(fx.schema_version == 1, "unsupported agent fixture version");
    ensure!(
        !fx.responses.is_empty() && fx.responses.len() <= MAX_RESPONSES,
        "agent fixtures need 1..={MAX_RESPONSES} responses"
    );
    ensure!(
        workflow.roles.values().any(|r| r.kind == "agent"),
        "--agent-fixtures needs at least one native agent role; command roles are never substituted"
    );
    for (name, role) in &workflow.roles {
        if role.kind == "agent" {
            ensure!(
                !role.clarification,
                "role {name}: clarification is not supported with --agent-fixtures"
            );
            ensure!(
                !role.resume_worker_session,
                "role {name}: resume_worker_session is not supported with --agent-fixtures"
            );
        }
    }
    for (n, e) in fx.responses.iter().enumerate() {
        let at = format!("agent fixture response {n}");
        let stage = workflow
            .stages
            .get(&e.stage)
            .with_context(|| format!("{at}: unknown stage {}", e.stage))?;
        let role = match e.gate {
            Gate::Worker => &stage.worker,
            Gate::Reviewer => &stage.reviewer,
            Gate::Unblocker => &stage.unblocker,
        };
        ensure!(
            !role.is_empty() && *role == e.role,
            "{at}: stage {} {:?} role is {role:?}, not {:?}",
            e.stage,
            e.gate,
            e.role
        );
        ensure!(
            workflow.roles.get(role).is_some_and(|r| r.kind == "agent"),
            "{at}: role {role} is not a native agent role; command roles cannot be scripted"
        );
        let allowed: &[&str] = match e.gate {
            Gate::Worker => &["complete", "blocked"],
            Gate::Reviewer => &["pass", "changes_required", "blocked"],
            Gate::Unblocker => &["retry", "blocked"],
        };
        ensure!(
            allowed.contains(&e.outcome.as_str()),
            "{at}: outcome {:?} is not supported for {:?}",
            e.outcome,
            e.gate
        );
        if let Some(route) = &e.route {
            ensure!(
                stage.routes.contains_key(route),
                "{at}: route {route:?} is not declared by stage {}",
                e.stage
            );
        }
        if !e.writes.is_empty() {
            ensure!(
                e.gate == Gate::Worker && e.outcome == "complete",
                "{at}: writes are only for a Worker complete response"
            );
            for (path, body) in &e.writes {
                crate::validate_relative_path(path).with_context(|| at.clone())?;
                ensure!(
                    !workflow.frozen_project_files.contains(path),
                    "{at}: {path} is a frozen project file"
                );
                ensure!(
                    stage.outputs.is_empty() || stage.outputs.contains(path),
                    "{at}: {path} is not a declared output of stage {}",
                    e.stage
                );
                ensure!(body.len() <= MAX_WRITE_BYTES, "{at}: {path} is too large");
            }
        }
    }
    Ok(fx)
}

/// Fixture responses already served in this run: every recorded invocation with the fixture
/// adapter, including an interrupted one. Derived from durable action records, so restart,
/// reset and resume can neither rewind a response nor reuse one.
pub fn served(actions: &Path) -> Result<usize> {
    let mut n = 0;
    let Ok(dir) = fs::read_dir(actions) else {
        return Ok(0);
    };
    for entry in dir {
        let path = entry?.path().join("invocation.json");
        if path.exists() {
            let v: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)
                .with_context(|| format!("read {}", path.display()))?;
            if v["adapter"] == "fixture" {
                n += 1;
            }
        }
    }
    Ok(n)
}

/// Select the fixture entry for the next action. `None` means the role is not a native
/// agent or no fixtures were frozen; with fixtures frozen, an agent role never falls back.
pub fn select(
    snapshot: &Snapshot,
    workflow: &Workflow,
    stage_name: &str,
    gate: Gate,
    role_name: &str,
    actions: &Path,
) -> Result<Option<FixtureCall>> {
    let Some(text) = &snapshot.agent_fixtures else {
        return Ok(None);
    };
    if workflow
        .roles
        .get(role_name)
        .is_none_or(|r| r.kind != "agent")
    {
        return Ok(None);
    }
    let fx = parse(text, workflow)?;
    let index = served(actions)?;
    let entry = fx.responses.get(index).with_context(|| {
        format!(
            "agent fixtures exhausted: {} responses served, none left for {stage_name} {gate:?} ({role_name}); no live agent is used",
            fx.responses.len()
        )
    })?;
    ensure!(
        entry.stage == stage_name && entry.gate == gate && entry.role == role_name,
        "agent fixture response {index} is for {} {:?} ({}), but the next action is {stage_name} {gate:?} ({role_name}); no live agent is used",
        entry.stage,
        entry.gate,
        entry.role
    );
    Ok(Some(FixtureCall {
        index,
        fixtures_sha256: text_sha(text),
        entry: entry.clone(),
        allowed_writes: workflow.stages[stage_name].outputs.clone(),
    }))
}

/// Visible in `trace`: what was frozen and how far it has been consumed.
pub fn summary(snapshot: &Snapshot, actions: &Path) -> Option<serde_json::Value> {
    let text = snapshot.agent_fixtures.as_ref()?;
    let total = serde_json::from_str::<Fixtures>(text)
        .map(|f| f.responses.len())
        .ok();
    Some(json!({"sha256": text_sha(text), "responses": total,
                "served": served(actions).ok()}))
}

fn head(cwd: &Path) -> Result<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(["rev-parse", "HEAD"])
        .output()
        .context("run git rev-parse")?;
    ensure!(out.status.success(), "git rev-parse HEAD failed");
    Ok(String::from_utf8(out.stdout)?.trim().to_owned())
}

/// Produce the response for one planned action in `cwd`. Reviewer and Worker identities are
/// bound to the real checkout: a Reviewer inspects its review worktree HEAD, which is the
/// exact candidate; a Worker without writes names the current HEAD, and a Worker with writes
/// leaves them uncommitted for Simon's normal checkpoint.
pub fn serve(call: &FixtureCall, cwd: &Path, action_dir: &Path) -> Result<InvocationOutcome> {
    let e = &call.entry;
    let action_id = action_dir
        .file_name()
        .and_then(|n| n.to_str())
        .context("action directory name")?;
    let (mut candidate, mut inspected) = (None, None);
    match (e.gate, e.outcome.as_str()) {
        (Gate::Worker, "complete") => {
            if e.writes.is_empty() {
                candidate = Some(head(cwd)?);
            }
            for (path, body) in &e.writes {
                ensure!(
                    call.allowed_writes.is_empty() || call.allowed_writes.contains(path),
                    "fixture write {path} is not a declared output"
                );
                crate::validate_relative_path(path)?;
                let mut target = cwd.to_path_buf();
                let parts: Vec<_> = Path::new(path).components().collect();
                for (i, part) in parts.iter().enumerate() {
                    target.push(part);
                    if i + 1 < parts.len() {
                        if !target.exists() {
                            fs::create_dir(&target)?;
                        }
                        let m = fs::symlink_metadata(&target)?;
                        ensure!(
                            m.is_dir() && !m.file_type().is_symlink(),
                            "fixture write path {path} crosses a non-directory or symlink"
                        );
                    }
                }
                if let Ok(m) = fs::symlink_metadata(&target) {
                    ensure!(
                        m.is_file() && !m.file_type().is_symlink(),
                        "fixture write target {path} is not a regular file"
                    );
                }
                fs::write(&target, body)?;
            }
        }
        (Gate::Reviewer, _) => inspected = Some(head(cwd)?),
        (Gate::Worker, "blocked") | (Gate::Unblocker, _) => {}
        _ => bail!("unsupported fixture outcome"),
    }
    let response = json!({"action_id": action_id, "outcome": e.outcome, "report": e.report,
        "route": e.route, "candidate_commit": candidate, "inspected_commit": inspected})
    .to_string();
    for (name, body) in [
        ("stdout.txt", format!("{response}\n")),
        ("stderr.txt", String::new()),
    ] {
        use std::io::Write;
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(action_dir.join(name))?
            .write_all(body.as_bytes())?;
    }
    Ok(InvocationOutcome {
        success: true,
        exit_code: Some(0),
        response: Some(response),
        session_id: None,
    })
}
