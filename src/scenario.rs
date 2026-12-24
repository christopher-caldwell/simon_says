//! Deterministic workflow scenarios and a preflight report.
//!
//! A scenario scripts the responses a role would return and asserts what the
//! frozen workflow does with them. It drives the production `State` machine and
//! the production `Response` envelope, and never starts a provider, a command,
//! Git or any file write. It checks the authored routes and bounds, not the
//! domain work, artifacts or Git checkpoints.
use crate::{
    routing::{Gate, Response, State, Status},
    Snapshot, Workflow,
};
use anyhow::{bail, ensure, Context, Result};
use serde::Deserialize;
use std::{fmt::Write as _, fs, io::Read, path::Path};

const MAX_FILE_BYTES: u64 = 64 * 1024;
const MAX_STEPS: usize = 200;
const MAX_TEXT_BYTES: usize = 4096;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scenario {
    pub schema_version: u32,
    pub name: String,
    /// Workflow template, relative to this scenario file. It is only read.
    pub workflow: String,
    /// Required terminal result; a scenario that stops early or runs long fails.
    pub expect: Expect,
    pub steps: Vec<Step>,
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Expect {
    /// `complete`, `stopped`, `awaiting_approval` or `rejected` (the controller would
    /// stop with an error and require reset).
    pub status: String,
    /// Substring of the stop reason or rejection message.
    pub reason: Option<String>,
    pub stage_transitions: Option<u32>,
}
/// One action: the expected next action, the scripted response and its effect.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    pub stage: String,
    pub gate: String,
    pub outcome: Option<String>,
    pub report: Option<String>,
    pub route: Option<String>,
    /// Defaults to a simulated checkpoint for a completing Worker.
    pub candidate_commit: Option<String>,
    /// Defaults to the current candidate for a Reviewer.
    pub inspected_commit: Option<String>,
    /// Defaults to the simulated action ID.
    pub action_id: Option<String>,
    /// Complete response text, parsed as an envelope. `$ACTION_ID` is replaced.
    pub raw: Option<String>,
    #[serde(default)]
    pub then: Then,
}
/// Assertions after the response. Unset fields are not checked.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Then {
    /// Substring of the error that makes the controller reject this response.
    pub rejected: Option<String>,
    pub status: Option<String>,
    /// Next action's stage and gate.
    pub next_stage: Option<String>,
    pub next_gate: Option<String>,
    /// Destination and route of a transition made by this response.
    pub transition_to: Option<String>,
    pub route: Option<String>,
    /// `advanced` or `unchanged` accepted checkpoint.
    pub checkpoint: Option<String>,
    pub stop_reason: Option<String>,
    pub stage_transitions: Option<u32>,
}

fn name<T: serde::Serialize>(value: T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}
fn check<T: std::fmt::Display + PartialEq>(
    step: usize,
    what: &str,
    expected: &T,
    actual: &T,
) -> Result<()> {
    ensure!(
        expected == actual,
        "step {step}: {what}: expected {expected}, actual {actual}"
    );
    Ok(())
}
fn contains(step: usize, what: &str, needle: &str, actual: &str) -> Result<()> {
    ensure!(
        actual.contains(needle),
        "step {step}: {what}: expected text containing {needle:?}, actual {actual:?}"
    );
    Ok(())
}

impl Scenario {
    pub fn load(path: &Path) -> Result<Self> {
        let meta = fs::symlink_metadata(path)
            .with_context(|| format!("inspect scenario {}", path.display()))?;
        ensure!(
            meta.is_file() && meta.len() <= MAX_FILE_BYTES,
            "scenario must be a regular file of at most {MAX_FILE_BYTES} bytes"
        );
        let mut text = String::new();
        fs::File::open(path)?
            .take(MAX_FILE_BYTES + 1)
            .read_to_string(&mut text)
            .context("read UTF-8 scenario")?;
        let scenario: Self = toml::from_str(&text).context("parse scenario TOML")?;
        scenario.validate()?;
        Ok(scenario)
    }
    fn validate(&self) -> Result<()> {
        ensure!(
            self.schema_version == 1,
            "unsupported scenario schema_version"
        );
        ensure!(
            !self.name.trim().is_empty() && !self.steps.is_empty() && self.steps.len() <= MAX_STEPS,
            "scenario needs a name and 1..={MAX_STEPS} steps"
        );
        ensure!(
            ["complete", "stopped", "awaiting_approval", "rejected"]
                .contains(&self.expect.status.as_str()),
            "expect.status must be complete, stopped, awaiting_approval or rejected"
        );
        for (index, step) in self.steps.iter().enumerate() {
            let strings = [&step.report, &step.raw, &step.route, &step.candidate_commit]
                .into_iter()
                .flatten();
            ensure!(
                strings.into_iter().all(|s| s.len() <= MAX_TEXT_BYTES),
                "step {}: text exceeds {MAX_TEXT_BYTES} bytes",
                index + 1
            );
            ensure!(
                step.raw.is_none()
                    || [
                        &step.outcome,
                        &step.report,
                        &step.route,
                        &step.candidate_commit,
                        &step.inspected_commit,
                        &step.action_id,
                    ]
                    .iter()
                    .all(|field| field.is_none()),
                "step {}: raw cannot be combined with structured response fields",
                index + 1
            );
            ensure!(
                step.raw.is_some() || step.outcome.is_some(),
                "step {}: set outcome or raw",
                index + 1
            );
            let then = &step.then;
            if let Some(rejected) = &then.rejected {
                ensure!(
                    !rejected.is_empty(),
                    "step {}: then.rejected must not be empty",
                    index + 1
                );
                ensure!(
                    then.status.is_none()
                        && then.next_stage.is_none()
                        && then.next_gate.is_none()
                        && then.transition_to.is_none()
                        && then.route.is_none()
                        && then.checkpoint.is_none()
                        && then.stop_reason.is_none()
                        && then.stage_transitions.is_none(),
                    "step {}: then.rejected cannot be combined with other assertions",
                    index + 1
                );
            }
        }
        Ok(())
    }
}

/// Run a scenario file. Returns a trace on success; any mismatch is an error.
pub fn run(path: &Path) -> Result<String> {
    let scenario = Scenario::load(path)?;
    let template = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
        .join(&scenario.workflow);
    // The same loader and validator that `validate`, `freeze` and `run` use.
    let snapshot = Snapshot::create(&template)?;
    ensure!(
        toml::from_str::<Workflow>(&snapshot.template)?
            .stages
            .values()
            .all(|s| s.participants.is_empty()),
        "scenarios do not simulate participant stages"
    );
    let workflow: Workflow = toml::from_str(&snapshot.template)?;
    let mut state = State::new(&workflow, "sim-baseline".into());
    let mut trace = format!(
        "scenario {:?} on workflow {:?}\n",
        scenario.name, workflow.name
    );
    let mut rejection: Option<String> = None;
    for (index, step) in scenario.steps.iter().enumerate() {
        let n = index + 1;
        ensure!(
            rejection.is_none(),
            "step {n}: unexpected extra step after the controller rejected a response"
        );
        ensure!(
            state.status == Status::Ready,
            "step {n}: unexpected extra step: workflow is already {} ({})",
            name(state.status),
            state.stop_reason.as_deref().unwrap_or("no reason recorded")
        );
        check(n, "stage", &step.stage, &state.stage)?;
        check(n, "gate", &step.gate, &name(state.gate))?;
        let action_id = format!("sim-action-{n}");
        state.start(action_id.clone())?;
        let text = match &step.raw {
            Some(raw) => raw.replace("$ACTION_ID", &action_id),
            None => envelope(&action_id, step, &state)?,
        };
        let (accepted, transitions) = (state.accepted_commit.clone(), state.stage_transitions);
        let last = state
            .last_transition
            .as_ref()
            .map(|t| t.review_action.clone());
        // Production envelope parsing and production transition semantics.
        let applied = serde_json::from_str::<Response>(&text)
            .context("invalid action response")
            .and_then(|mut response| {
                // Like the controller, checkpoint a completing Worker that gave no commit.
                if state.gate == Gate::Worker
                    && response.outcome == "complete"
                    && response.candidate_commit.is_none()
                {
                    response.candidate_commit = Some(format!("sim-commit-{action_id}"));
                }
                state.apply(&workflow, response)
            });
        match (applied, &step.then.rejected) {
            (Err(error), Some(expected)) => {
                let error = format!("{error:#}");
                contains(n, "rejection", expected, &error)?;
                let _ = writeln!(trace, "{n:>2} {}/{} -> REJECTED: {error}", step.stage, step.gate);
                rejection = Some(error);
                continue;
            }
            (Err(error), None) => bail!(
                "step {n}: unexpected rejection of {}/{} response: {error:#}",
                step.stage,
                step.gate
            ),
            (Ok(()), Some(expected)) => bail!(
                "step {n}: expected rejection containing {expected:?}, actual response was accepted (status {})",
                name(state.status)
            ),
            (Ok(()), None) => {}
        }
        let then = &step.then;
        let moved = state.stage_transitions != transitions
            || state.last_transition.as_ref().map(|t| &t.review_action) != last.as_ref();
        if then.transition_to.is_some() || then.route.is_some() {
            let transition = state.last_transition.as_ref().filter(|_| moved);
            if let Some(v) = &then.transition_to {
                let actual = transition.map_or("no transition".into(), |t| t.to_stage.clone());
                check(n, "transition destination", v, &actual)?;
            }
            if let Some(v) = &then.route {
                let actual = transition.map_or("no transition".into(), |t| {
                    t.selected_route.clone().unwrap_or_else(|| "none".into())
                });
                check(n, "selected route", v, &actual)?;
            }
        }
        if let Some(v) = &then.status {
            check(n, "status", v, &name(state.status))?;
        }
        if let Some(v) = &then.next_stage {
            check(n, "next stage", v, &state.stage)?;
        }
        if let Some(v) = &then.next_gate {
            check(n, "next gate", v, &name(state.gate))?;
        }
        if let Some(v) = &then.checkpoint {
            let actual = if state.accepted_commit == accepted {
                "unchanged"
            } else {
                "advanced"
            };
            check(n, "accepted checkpoint", v, &actual.to_owned())?;
        }
        if let Some(v) = then.stage_transitions {
            check(n, "stage transitions", &v, &state.stage_transitions)?;
        }
        if let Some(v) = &then.stop_reason {
            contains(
                n,
                "stop reason",
                v,
                state.stop_reason.as_deref().unwrap_or("none"),
            )?;
        }
        let next = if state.status == Status::Ready {
            format!(", next {}/{}", state.stage, name(state.gate))
        } else {
            String::new()
        };
        let _ = writeln!(
            trace,
            "{n:>2} {}/{} {} -> {}{next} (transitions {})",
            step.stage,
            step.gate,
            step.outcome.as_deref().unwrap_or("raw"),
            name(state.status),
            state.stage_transitions
        );
    }
    let expect = &scenario.expect;
    let (status, reason) = match &rejection {
        Some(error) => ("rejected".to_owned(), Some(error.clone())),
        None => (name(state.status), state.stop_reason.clone()),
    };
    if status == "ready" {
        bail!(
            "scenario ended before a terminal state: expected {}, actual next action {}/{} (truncated scenario?)",
            expect.status,
            state.stage,
            name(state.gate)
        );
    }
    ensure!(
        status == expect.status,
        "final status: expected {}, actual {status} ({})",
        expect.status,
        reason.as_deref().unwrap_or("no reason recorded")
    );
    if let Some(expected) = &expect.reason {
        ensure!(
            reason
                .as_deref()
                .is_some_and(|r| r.contains(expected.as_str())),
            "final reason: expected text containing {expected:?}, actual {:?}",
            reason.unwrap_or_default()
        );
    }
    if let Some(expected) = expect.stage_transitions {
        ensure!(
            expected == state.stage_transitions,
            "final stage transitions: expected {expected}, actual {}",
            state.stage_transitions
        );
    }
    let _ = writeln!(
        trace,
        "PASSED: {status}. Simulated: role responses and commit IDs. Not performed: providers, commands, Git, output, schema and frozen-file checks."
    );
    Ok(trace)
}

fn envelope(action_id: &str, step: &Step, state: &State) -> Result<String> {
    let outcome = step.outcome.as_deref().unwrap_or_default();
    let gate = name(state.gate);
    let candidate = step.candidate_commit.clone();
    let inspected = step.inspected_commit.clone().or_else(|| {
        (gate == "reviewer")
            .then(|| state.candidate_commit.clone())
            .flatten()
    });
    let mut value = serde_json::json!({
        "action_id": step.action_id.as_deref().unwrap_or(action_id),
        "outcome": outcome,
        "report": step.report.as_deref().unwrap_or("scripted response"),
        "candidate_commit": candidate,
        "inspected_commit": inspected,
    });
    if let Some(route) = &step.route {
        value["route"] = route.clone().into();
    }
    Ok(value.to_string())
}

/// Describe stages, responsibilities, routes and bounds of a validated workflow.
pub fn preflight_report(workflow: &Workflow) -> String {
    let mut out = String::new();
    let kind = |role: &str| {
        workflow
            .roles
            .get(role)
            .map_or("?", |r| r.kind.as_str())
            .to_owned()
    };
    let bound = workflow
        .max_stage_transitions
        .map_or("none (acyclic workflow)".to_owned(), |m| m.to_string());
    let _ = writeln!(
        out,
        "workflow {} (start: {})",
        workflow.name, workflow.start
    );
    let _ = writeln!(out, "max_stage_transitions: {bound}");
    let _ = writeln!(
        out,
        "frozen project files: {}",
        workflow.frozen_project_files.len()
    );
    for (stage_name, stage) in &workflow.stages {
        let selector = if stage.routes.is_empty() {
            "none"
        } else if stage.worker_selects_route() {
            "worker"
        } else {
            "reviewer"
        };
        let _ = writeln!(out, "stage {stage_name}");
        if stage.participants.is_empty() {
            let _ = writeln!(out, "  worker: {} ({})", stage.worker, kind(&stage.worker));
        }
        for (id, role) in &stage.participants {
            let _ = writeln!(out, "  participant {id}: {role} ({})", kind(role));
        }
        if stage.reviewer.is_empty() {
            let _ = writeln!(
                out,
                "  reviewer: none (direct handoff after mechanical checks)"
            );
        } else {
            let _ = writeln!(
                out,
                "  reviewer: {} ({}); max_review_cycles {}",
                stage.reviewer,
                kind(&stage.reviewer),
                stage.max_review_cycles
            );
        }
        if stage.unblocker.is_empty() {
            let _ = writeln!(out, "  unblocker: none (a blocked action stops)");
        } else {
            let _ = writeln!(
                out,
                "  unblocker: {} ({}); one retry per blocked attempt",
                stage.unblocker,
                kind(&stage.unblocker)
            );
        }
        let _ = writeln!(out, "  route selector: {selector}");
        let _ = writeln!(out, "  on_pass: {}", stage.on_pass);
        for (label, to) in &stage.routes {
            let _ = writeln!(out, "  route {label} -> {to}");
        }
        let _ = writeln!(out, "  approval_required: {}", stage.approval_required,);
        if !stage.participants.is_empty() {
            let approval = match stage.approval {
                None => "none (advances when all have submitted)",
                Some(crate::SubmissionApproval::Group) => "group",
                Some(crate::SubmissionApproval::Individual) => "individual",
            };
            let _ = writeln!(out, "  submission approval: {approval}");
        }
    }
    out
}
