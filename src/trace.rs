//! Read-only run trace and live watch.
//!
//! Everything here reads existing durable records without taking the run lock, writing, or
//! signalling any process. A view is a point-in-time observation: `state.json` is
//! authoritative, per-action files are evidence, and `events.jsonl` is an audit trail that
//! older runs lack. Output is bounded; provider logs are referenced by path and size only.
use crate::{
    provider::{self, CANCEL_REQUEST},
    routing::Status,
    store::{RunRecord, RunStore, EVENTS_FILE},
};
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::{
    fs,
    io::{Read, Write},
    path::Path,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const MAX_RECORD_BYTES: u64 = 8 * 1024 * 1024;
const MAX_EVENT_BYTES: u64 = 8 * 1024 * 1024;
const MAX_ACTIONS: usize = 5000;
const SHOWN_ACTIONS: usize = 200;
const EXCERPT: usize = 300;
pub const LIVENESS: &str = "not inferred: viewers never probe or signal processes; a running status only means state.json recorded an action as running";

fn read_bounded(path: &Path, limit: u64) -> Option<Vec<u8>> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() > limit {
        return None;
    }
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let mut bytes = Vec::new();
    options
        .open(path)
        .ok()?
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= limit).then_some(bytes)
}
fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&read_bounded(path, MAX_RECORD_BYTES)?).ok()
}
fn mtime(path: &Path) -> Option<u64> {
    fs::symlink_metadata(path)
        .ok()?
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs())
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}
/// Truncate on a character boundary; reports are model output and may be large or sensitive.
fn excerpt(text: &str) -> String {
    let mut out: String = text.chars().take(EXCERPT).collect();
    if text.chars().count() > EXCERPT {
        out.push('…');
    }
    out
}
fn file_ref(dir: &Path, name: &str) -> Value {
    match fs::symlink_metadata(dir.join(name)) {
        Ok(m) if m.is_file() => json!({"path": dir.join(name), "bytes": m.len()}),
        _ => Value::Null,
    }
}
fn action_number(name: &str) -> Option<u64> {
    name.strip_prefix("action-")?.parse().ok()
}

fn read_events(root: &Path) -> (Vec<Value>, bool, usize) {
    let path = root.join(EVENTS_FILE);
    let exists = fs::symlink_metadata(&path).is_ok();
    let Some(bytes) = read_bounded(&path, MAX_EVENT_BYTES) else {
        return (vec![], exists, 0);
    };
    let (mut events, mut bad) = (vec![], 0);
    for line in String::from_utf8_lossy(&bytes).lines() {
        match serde_json::from_str::<Value>(line) {
            Ok(v) if v.is_object() => events.push(v),
            _ => bad += 1, // a torn final line from a concurrent append is expected
        }
    }
    (events, exists, bad)
}

/// Build the full trace view. `state` is exactly the run's recorded state; all other fields
/// are derived and labelled with how they were established.
pub fn collect(run_dir: &Path) -> Result<Value> {
    let record = RunStore::read_status(run_dir)?;
    let root = run_dir.canonicalize().context("run directory not found")?;
    let (events, has_events, bad_events) = read_events(&root);
    let first_logged_action = events
        .iter()
        .filter(|e| e["event"] == "controller_started")
        .filter_map(|e| e["next_action"].as_u64())
        .min();
    let by_action = |kind: &str, id: &str| {
        events
            .iter()
            .rev()
            .find(|e| e["event"] == kind && e["action_id"] == id)
            .cloned()
    };
    let state = &record.state;
    let live = matches!(state.status, Status::Preparing | Status::Running);

    let mut names: Vec<(u64, String)> = vec![];
    let mut truncated = false;
    if let Ok(entries) = fs::read_dir(root.join("actions")) {
        for entry in entries.flatten() {
            if let Some(n) = entry
                .file_name()
                .to_str()
                .and_then(|n| action_number(n).map(|k| (k, n.to_owned())))
            {
                names.push(n);
            }
            if names.len() >= MAX_ACTIONS {
                truncated = true;
                break;
            }
        }
    }
    names.sort();
    let mut attempts: std::collections::BTreeMap<(String, String), u64> = Default::default();
    let mut actions = vec![];
    for (number, id) in &names {
        let dir = root.join("actions").join(id);
        let packet = read_json(&dir.join("packet.json")).unwrap_or(Value::Null);
        let stage = packet["stage"].as_str().unwrap_or("?").to_owned();
        let gate = packet["gate"].as_str().unwrap_or("?").to_owned();
        let attempt = attempts.entry((stage.clone(), gate.clone())).or_insert(0);
        *attempt += 1;
        let plan = read_json(&dir.join("invocation.json")).unwrap_or(Value::Null);
        let process = read_json(&dir.join("process.json"));
        let outcome = read_json(&dir.join("outcome.json"));
        let failure = read_json(&dir.join("failure.json"));
        let cancel_out = read_json(&dir.join("cancel-outcome.json"));
        let is_current = state.action_id.as_deref() == Some(id.as_str());
        let current_live = is_current && live;

        let recorded = outcome.as_ref().map(|o| {
            let response = o["response"]
                .as_str()
                .and_then(|r| serde_json::from_str::<Value>(r).ok());
            json!({
                "success": o["success"], "exit_code": o["exit_code"],
                "response_outcome": response.as_ref().map(|r| r["outcome"].clone()),
                "route": response.as_ref().map(|r| r["route"].clone()),
                "candidate_commit": response.as_ref().map(|r| r["candidate_commit"].clone()),
                "inspected_commit": response.as_ref().map(|r| r["inspected_commit"].clone()),
                "report_excerpt": response.as_ref().and_then(|r| r["report"].as_str().map(excerpt)),
                "parsed": response.is_some(),
            })
        });
        let applied = by_action("applied", id);
        let reset = by_action("reset", id);
        let cancelled = cancel_out.as_ref().map(|c| c["result"].clone());
        let disposition = if applied.is_some() {
            "committed"
        } else if cancelled.is_some() || by_action("cancelled", id).is_some() {
            "cancelled_not_committed"
        } else if reset.is_some() {
            "reset_not_committed"
        } else if current_live && outcome.is_none() && failure.is_none() {
            "in_flight"
        } else if first_logged_action.is_none_or(|first| *number < first) {
            "unknown_legacy"
        } else if failure.is_some() && outcome.is_none() {
            "failed_not_committed"
        } else if outcome.is_some() && is_current {
            "outcome_recorded_not_committed"
        } else if outcome.is_some() {
            "no_commit_record"
        } else {
            "no_outcome_not_committed"
        };

        let request = fs::symlink_metadata(dir.join(CANCEL_REQUEST))
            .ok()
            .map(|_| {
                let valid = provider::read_cancel_request(&dir.join(CANCEL_REQUEST)).filter(|r| {
                    r["run_id"] == record.run_id
                        && r["action_id"] == id.as_str()
                        && r["snapshot_digest"] == record.snapshot_digest
                });
                let disposition = if let Some(out) = &cancel_out {
                    format!("honored_{}", out["result"].as_str().unwrap_or("unknown"))
                } else if valid.is_none() {
                    "invalid_or_incomplete".to_owned()
                } else if current_live {
                    "pending_controller_must_observe_it".to_owned()
                } else {
                    "late_not_applied".to_owned()
                };
                json!({"disposition": disposition,
                   "requested_at_unix": valid.as_ref().map(|r| r["requested_at_unix"].clone())})
            });

        let started = process
            .as_ref()
            .and(mtime(&dir.join("process.json")))
            .or_else(|| mtime(&dir.join("packet.json")));
        let ended = ["outcome.json", "failure.json", "cancel-outcome.json"]
            .iter()
            .filter_map(|n| mtime(&dir.join(n)))
            .max();
        let (elapsed, elapsed_basis) = match (started, ended) {
            (Some(s), _) if current_live && ended.is_none() => {
                (Some(now().saturating_sub(s)), "running_now_from_file_times")
            }
            (Some(s), Some(e)) => (Some(e.saturating_sub(s)), "file_times"),
            _ => (None, "unavailable"),
        };
        actions.push(json!({
            "action_id": id, "stage": stage, "gate": gate, "role": packet["role"],
            "attempt": *attempt, "current": is_current,
            "adapter": plan["adapter"], "timeout_seconds": plan["timeout_seconds"],
            "process": process, "elapsed_seconds": elapsed, "elapsed_basis": elapsed_basis,
            "baseline_commit": packet["baseline_commit"], "candidate_commit_input": packet["candidate_commit"],
            "recorded_outcome": recorded,
            "disposition": disposition,
            "applied": applied.map(|e| json!({"at_unix": e["at_unix"], "via": e["via"], "status_after": e["status_after"], "stage_after": e["stage_after"], "gate_after": e["gate_after"], "transition": e["transition"]})),
            "failed": failure.is_some(),
            "failure": failure.as_ref().map(|f| f["error"].as_str().map(excerpt)),
            "cancel_request": request,
            "cancel_outcome": cancel_out.as_ref().map(|c| json!({"result": c["result"], "detail": c["detail"], "limits": c["limits"]})),
            "format_correction": dir.join("format-correction").is_dir(),
            "evidence": {"dir": dir, "packet": file_ref(&dir, "packet.json"), "invocation": file_ref(&dir, "invocation.json"),
                "outcome": file_ref(&dir, "outcome.json"), "failure": file_ref(&dir, "failure.json"),
                "stdout": file_ref(&dir, "stdout.txt"), "stderr": file_ref(&dir, "stderr.txt"),
                "cancel_request": file_ref(&dir, CANCEL_REQUEST), "cancel_outcome": file_ref(&dir, "cancel-outcome.json")},
        }));
    }
    let total = actions.len();
    if actions.len() > SHOWN_ACTIONS {
        actions.drain(..actions.len() - SHOWN_ACTIONS);
    }

    let transitions: Vec<Value> = events
        .iter()
        .filter(|e| e["transition"].is_object())
        .map(|e| json!({"at_unix": e["at_unix"], "via": e["via"].as_str().unwrap_or("approval"), "action_id": e["action_id"], "transition": e["transition"]}))
        .collect();
    let restarts = events
        .iter()
        .filter(|e| e["event"] == "controller_started")
        .count();
    let current = actions.iter().find(|a| a["current"] == true).cloned();
    let continuation = RunStore::read_verified(&root)
        .ok()
        .and_then(|(_, snapshot)| snapshot.continuation)
        .and_then(|lineage| serde_json::to_value(lineage).ok());
    let max_attempts = RunStore::read_verified(&root)
        .ok()
        .and_then(|(_, snapshot)| toml::from_str::<crate::Workflow>(&snapshot.template).ok())
        .and_then(|w| {
            // A participant stage's limit is per participant, not for this run's dispatches.
            let stage = w.stages.get(&state.stage)?;
            stage.max_attempts.filter(|_| stage.participants.is_empty())
        });
    let agent_fixtures = RunStore::read_verified(&root)
        .ok()
        .and_then(|(_, snapshot)| crate::fixtures::summary(&snapshot, &root.join("actions")));
    let participants = participant_runs(&root);
    Ok(json!({
        "schema": 1,
        "participants": participants,
        "continuation": continuation,
        "agent_fixtures": agent_fixtures,
        "observed_at_unix": now(),
        "run_dir": root,
        "run_id": record.run_id,
        "liveness": LIVENESS,
        "state": {
            "status": state.status, "stage": state.stage, "gate": state.gate, "action_id": state.action_id,
            "review_cycles": state.review_cycles, "stage_transitions": state.stage_transitions,
            "stage_attempts": state.stage_attempts, "max_attempts": max_attempts,
            "accepted_commit": state.accepted_commit, "candidate_commit": state.candidate_commit,
            "candidate_route": state.candidate_route, "stop_reason": state.stop_reason,
            "pending_approval": state.pending_approval,
            "pending_clarification": state.pending_clarification,
            "answered_clarifications": state.clarifications.iter().map(|c| json!({"request_id": c.request_id, "action_id": c.action_id, "role": c.role, "gate": c.gate, "answer_bytes": c.answer.len()})).collect::<Vec<_>>(),
            "approvals": state.approvals.len(),
        },
        "latest_committed_transition": state.last_transition.as_ref().map(|t| json!({"from": t.from_stage, "to": t.to_stage, "route": t.selected_route, "commit": t.reviewed_commit, "review_action": t.review_action})),
        "current_action": current,
        "feedback": state.feedback.iter().rev().take(3).rev().map(|f| excerpt(f)).collect::<Vec<_>>(),
        "transitions": transitions,
        "history": {
            "event_log": has_events, "unreadable_event_lines": bad_events, "controller_starts": restarts,
            "transitions_in_log": transitions.len(), "stage_transitions_in_state": state.stage_transitions,
            "note": if has_events { "events are written after the state they describe; state.json is authoritative" } else { "no event log: this run predates it; history is not reconstructed beyond per-action evidence and the latest transition" },
        },
        "actions_total": total, "actions_truncated": truncated || total > SHOWN_ACTIONS,
        "actions": actions,
        "next_steps": next_steps(&record, &root, current.as_ref().is_some_and(|a| a["failed"] == true)),
    }))
}

/// Each participant attempt's own run directory and recorded status.
fn participant_runs(root: &Path) -> Vec<Value> {
    let children = |dir: &Path| {
        let mut paths: Vec<_> = fs::read_dir(dir)
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .map(|e| e.path())
            .collect();
        paths.sort();
        paths
    };
    children(&root.join(crate::participants::DIR))
        .iter()
        .flat_map(|visit| children(visit))
        .map(|dir| {
            let record = RunStore::read_status(&dir).ok();
            json!({"run_dir": dir, "status": record.as_ref().map(|r| r.state.status),
                   "revision": record.as_ref().map(|r| r.state.prior_submissions.len() + 1),
                   "session_fallback": record.as_ref().and_then(|r| r.state.session_fallback.clone()),
                   "pending_clarification": record.as_ref().and_then(|r| r.state.pending_clarification.clone()),
                   "stop_reason": record.and_then(|r| r.state.stop_reason)})
        })
        .collect()
}

/// Allowed operator actions for the recorded state. Recorded state is never treated as proof
/// of process health or semantic success.
pub fn next_steps(record: &RunRecord, root: &Path, failed: bool) -> Vec<String> {
    let r = root.display();
    let s = &record.state;
    let id = s.action_id.as_deref().unwrap_or("?");
    let in_participants = s.action_id.is_some()
        && fs::read(root.join("actions").join(id).join("packet.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .is_some_and(|p| p["participants"].is_array());
    match s.status {
        Status::Running if in_participants => vec![
            format!("Participants run separately (listed as participant runs). If a controller is executing, wait (simon-says watch {r}) or simon-says cancel {r} --expected-action {id}"),
            format!("If no controller is running, simon-says resume {r} keeps completed participants and reports any that need their own recovery"),
        ],
        Status::Ready => vec![format!("simon-says resume {r}")],
        Status::AwaitingParticipants => vec![format!("Answer a participant's question with simon-says answer {r} --request ID --stdin, discuss an open question or submitted report with simon-says discuss {r} --participant ID, or revise a submitted report; read submissions with simon-says submissions {r} and record any required approval with simon-says approve-submissions; then simon-says resume {r}")],
        Status::Preparing | Status::Running if failed => vec![
            format!("A failure is recorded for {id} (see its failure.json); the action is uncertain and nothing further is dispatched. Confirm its processes and descendants exited and reconcile external effects, then simon-says reset {r} --acknowledge-external-effects"),
        ],
        Status::Preparing => vec![
            format!("{id} is being prepared. If a controller is running, wait (simon-says watch {r}); cancel is available once it is running"),
            format!("If no controller is running the state is stale and resume refuses it: reconcile effects, then simon-says reset {r} --acknowledge-external-effects"),
        ],
        Status::Running => vec![
            format!("If a controller is executing {id}: wait (simon-says watch {r}), or ask it to stop: simon-says cancel {r} --expected-action {id}"),
            format!("If no controller is running the state is stale and resume refuses it: confirm its processes and descendants exited, reconcile external effects, then simon-says reset {r} --acknowledge-external-effects"),
        ],
        Status::Stopped => {
            let reason = s.stop_reason.as_deref().unwrap_or("unspecified");
            let mut steps = vec![format!("Read the stop reason: {}", excerpt(reason))];
            steps.push(if reason.starts_with("cancelled by operator") {
                format!("Nothing is dispatched. After reconciling effects of {id}, simon-says reset {r} --acknowledge-external-effects requeues it; the cancelled outcome is never replayed automatically")
            } else {
                format!("Inspect, reconcile effects, then reset if the reason permits: simon-says reset {r} --acknowledge-external-effects")
            });
            steps
        }
        Status::AwaitingApproval => match &s.pending_approval {
            Some(p) => vec![format!("simon-says approve {r} --expected-approval {} --expected-commit {} --expected-digest {}", p.approval_id, p.commit, record.snapshot_digest)],
            None => vec!["Approval state is missing its pending identity; inspect state.json".into()],
        },
        Status::AwaitingClarification => match &s.pending_clarification {
            Some(p) => {
                let mut steps = vec![format!("Answer the question from {} with: printf '%s' \"$ANSWER\" | simon-says answer {r} --request {} --stdin ; then simon-says resume {r}", p.role, p.request_id)];
                if !p.report.is_empty() {
                    steps.push(format!("Its report with the question (full text in simon-says status {r}): {}", excerpt(&p.report)));
                }
                steps.push(format!("An agent role can discuss the open question first: simon-says discuss {r} --stdin"));
                steps
            }
            None => vec!["Clarification state is missing its pending question; inspect state.json".into()],
        },
        Status::ApprovalChecking => vec![format!("An approval check is recorded as in progress. If no approve command is still running it was interrupted: reconcile, then simon-says reset {r} --acknowledge-external-effects to return to awaiting_approval")],
        Status::AdoptionChecking => vec![format!("An adoption check is recorded as in progress. If no adopt command is still running it was interrupted: reconcile processes and effects, then retry adopt-worker or adopt-reviewer for {id} with --reconcile-check")],
        Status::Initializing => vec![format!("simon-says recover-init {r} (see docs/design/recovery.md before acknowledging effects)")],
        Status::Complete => vec![format!("Outputs are in {r}/worktree; optionally simon-says cleanup-reviews {r} --acknowledge-processes-exited")],
    }
}

fn opt(v: &Value) -> String {
    v.as_str().map_or_else(|| "-".into(), str::to_owned)
}
fn secs(v: &Value) -> String {
    v.as_u64().map_or_else(|| "n/a".into(), |s| format!("{s}s"))
}
fn short(commit: &Value) -> String {
    commit
        .as_str()
        .map_or_else(|| "-".into(), |c| c.chars().take(10).collect())
}

fn render_action(a: &Value, out: &mut String) {
    out.push_str(&format!(
        "  {} {}/{} role={} attempt={} elapsed={} -> {}\n",
        opt(&a["action_id"]),
        opt(&a["stage"]),
        opt(&a["gate"]),
        opt(&a["role"]),
        a["attempt"],
        secs(&a["elapsed_seconds"]),
        opt(&a["disposition"]),
    ));
    if let Some(r) = a["recorded_outcome"].as_object().filter(|r| !r.is_empty()) {
        out.push_str(&format!(
            "      recorded outcome: {} route={} candidate={} inspected={} exit={}\n",
            opt(&r["response_outcome"]),
            opt(&r["route"]),
            short(&r["candidate_commit"]),
            short(&r["inspected_commit"]),
            r["exit_code"],
        ));
        if let Some(text) = r["report_excerpt"].as_str() {
            out.push_str(&format!("      report: {}\n", text.replace('\n', " ")));
        }
    }
    if let Some(t) = a["applied"]["transition"].as_object() {
        out.push_str(&format!(
            "      transition: {} -> {} route={}\n",
            opt(&t["from"]),
            opt(&t["to"]),
            opt(&t["route"])
        ));
    }
    if let Some(f) = a["failure"].as_str() {
        out.push_str(&format!("      failure: {f}\n"));
    }
    if let Some(c) = a["cancel_request"].as_object() {
        out.push_str(&format!(
            "      cancel request: {}\n",
            opt(&c["disposition"])
        ));
    }
    if let Some(c) = a["cancel_outcome"].as_object() {
        out.push_str(&format!(
            "      cancel outcome: {} - {}\n",
            opt(&c["result"]),
            opt(&c["detail"])
        ));
    }
    out.push_str(&format!("      evidence: {}\n", opt(&a["evidence"]["dir"])));
}

/// Human-readable form of `collect`. Uses the same bounded fields as the JSON view.
pub fn render(view: &Value) -> String {
    let s = &view["state"];
    let mut out = format!(
        "run {}  status={} stage={} gate={} action={}\n",
        opt(&view["run_id"]),
        opt(&s["status"]),
        opt(&s["stage"]),
        opt(&s["gate"]),
        opt(&s["action_id"]),
    );
    out.push_str(&format!(
        "accepted={} candidate={} candidate_route={} review_cycles={} stage_transitions={} stage_attempts={}/{} approvals={}\n",
        short(&s["accepted_commit"]), short(&s["candidate_commit"]), opt(&s["candidate_route"]),
        s["review_cycles"], s["stage_transitions"], s["stage_attempts"],
        s["max_attempts"].as_u64().map_or("unbounded".to_string(), |m| m.to_string()), s["approvals"],
    ));
    out.push_str(&format!("liveness: {}\n", opt(&view["liveness"])));
    if let Some(f) = view["agent_fixtures"].as_object() {
        out.push_str(&format!(
            "agent fixtures: sha256={} served={}/{} (native agent roles are scripted; command roles run for real)\n",
            opt(&f["sha256"]), opt(&f["served"]), opt(&f["responses"]),
        ));
    }
    if let Some(c) = view["continuation"].as_object() {
        out.push_str(&format!(
            "continuation of {} (digest {}) at checkpoint {} workflow {}; reason: {}\n",
            opt(&c["parent_run_id"]),
            opt(&c["parent_snapshot_digest"]),
            short(&c["checkpoint"]),
            opt(&c["parent_workflow"]),
            excerpt(c["reason"].as_str().unwrap_or("")),
        ));
        for e in c["evidence"].as_array().into_iter().flatten() {
            out.push_str(&format!(
                "  reused evidence {}: {} blob={} sha256={} -> stage {}\n",
                opt(&e["id"]),
                opt(&e["path"]),
                short(&e["blob_oid"]),
                short(&e["sha256"]),
                opt(&e["target_stage"]),
            ));
        }
    }
    if let Some(reason) = s["stop_reason"].as_str() {
        out.push_str(&format!("stop reason: {}\n", excerpt(reason)));
    }
    let p = &s["pending_approval"];
    if p.is_object() {
        out.push_str(&format!(
            "pending approval: id={} stage={} commit={} route={}\n",
            opt(&p["approval_id"]),
            opt(&p["stage"]),
            short(&p["commit"]),
            opt(&p["route"])
        ));
    }
    if let Some(t) = view["latest_committed_transition"].as_object() {
        out.push_str(&format!(
            "latest committed transition: {} -> {} route={} commit={}\n",
            opt(&t["from"]),
            opt(&t["to"]),
            opt(&t["route"]),
            short(&t["commit"])
        ));
    }
    for line in view["feedback"].as_array().into_iter().flatten() {
        out.push_str(&format!("feedback: {}\n", opt(line).replace('\n', " ")));
    }
    let h = &view["history"];
    out.push_str(&format!(
        "history: {} (controller starts: {}, transitions logged {} of {} in state)\n",
        h["note"].as_str().unwrap_or(""),
        h["controller_starts"],
        h["transitions_in_log"],
        h["stage_transitions_in_state"],
    ));
    if let Some(a) = view["current_action"]
        .as_object()
        .map(|_| &view["current_action"])
    {
        out.push_str("current action:\n");
        render_action(a, &mut out);
    }
    if let Some(list) = view["transitions"].as_array().filter(|l| !l.is_empty()) {
        out.push_str("committed transitions (from event log):\n");
        for t in list {
            out.push_str(&format!(
                "  {} -> {} route={} via {} ({})\n",
                opt(&t["transition"]["from"]),
                opt(&t["transition"]["to"]),
                opt(&t["transition"]["route"]),
                opt(&t["via"]),
                opt(&t["action_id"])
            ));
        }
    }
    for p in view["participants"].as_array().into_iter().flatten() {
        out.push_str(&format!(
            "participant run: {} status={} revision={}\n",
            opt(&p["run_dir"]),
            opt(&p["status"]),
            p["revision"]
                .as_u64()
                .map_or_else(|| "-".into(), |n| n.to_string())
        ));
        let q = &p["pending_clarification"];
        if q.is_object() {
            out.push_str(&format!(
                "  question (request {}): {}\n",
                opt(&q["request_id"]),
                excerpt(&opt(&q["question"])).replace('\n', " ")
            ));
            if let Some(report) = q["report"].as_str() {
                out.push_str(&format!(
                    "  its report: {}\n",
                    excerpt(report).replace('\n', " ")
                ));
            }
        }
    }
    out.push_str(&format!(
        "actions ({} total{}):\n",
        view["actions_total"],
        if view["actions_truncated"] == true {
            ", oldest omitted"
        } else {
            ""
        }
    ));
    for a in view["actions"].as_array().into_iter().flatten() {
        render_action(a, &mut out);
    }
    out.push_str("next steps:\n");
    for step in view["next_steps"].as_array().into_iter().flatten() {
        out.push_str(&format!("  - {}\n", opt(step)));
    }
    out
}

fn fingerprint(view: &Value) -> String {
    let cur = &view["current_action"];
    json!([
        view["participants"],
        view["state"],
        view["actions_total"],
        view["history"]["transitions_in_log"],
        view["history"]["controller_starts"],
        cur["disposition"],
        cur["recorded_outcome"],
        cur["failure"],
        cur["cancel_request"],
        cur["cancel_outcome"],
    ])
    .to_string()
}
/// Pending questions of this run and its participants: (request ID, role, question).
fn questions(view: &Value) -> Vec<(String, String, String)> {
    std::iter::once(&view["state"])
        .chain(view["participants"].as_array().into_iter().flatten())
        .map(|p| &p["pending_clarification"])
        .filter(|q| q.is_object())
        .map(|q| {
            (
                opt(&q["request_id"]),
                opt(&q["role"]),
                excerpt(&opt(&q["question"])).replace('\n', " "),
            )
        })
        .collect()
}
fn finished(view: &Value) -> bool {
    // A recorded failure leaves state running/preparing but nothing will advance it.
    (matches!(
        view["state"]["status"].as_str(),
        Some("running" | "preparing")
    ) && view["current_action"]["failed"] == true)
        || matches!(
            view["state"]["status"].as_str(),
            Some(
                "complete"
                    | "stopped"
                    | "awaiting_approval"
                    | "awaiting_clarification"
                    | "awaiting_participants"
                    | "approval_checking"
                    | "adoption_checking"
                    | "initializing"
            )
        )
}

/// Follow a run until it needs an operator or ends, or `timeout` elapses. Each poll is an
/// independent read; exiting (or being killed) never affects the controller.
pub fn watch(
    run_dir: &Path,
    interval: Duration,
    timeout: Option<Duration>,
    json_lines: bool,
    out: &mut impl Write,
) -> Result<()> {
    let start = Instant::now();
    let mut last = String::new();
    let mut asked = std::collections::HashSet::new();
    loop {
        let view = collect(run_dir)?;
        let print = fingerprint(&view);
        if print != last {
            if json_lines {
                writeln!(out, "{}", serde_json::to_string(&view)?)?;
            } else if last.is_empty() {
                write!(out, "{}", render(&view))?;
                for (id, role, question) in questions(&view) {
                    writeln!(out, "question from {role} (request {id}): {question}")?;
                    asked.insert(id);
                }
            } else {
                let s = &view["state"];
                writeln!(
                    out,
                    "[{}] status={} stage={} gate={} action={} stage_transitions={}",
                    view["observed_at_unix"],
                    opt(&s["status"]),
                    opt(&s["stage"]),
                    opt(&s["gate"]),
                    opt(&s["action_id"]),
                    s["stage_transitions"]
                )?;
                for p in view["participants"].as_array().into_iter().flatten() {
                    writeln!(
                        out,
                        "  participant run: {} status={}",
                        opt(&p["run_dir"]),
                        opt(&p["status"])
                    )?;
                }
                for (id, role, question) in questions(&view) {
                    if asked.insert(id.clone()) {
                        writeln!(out, "  question from {role} (request {id}): {question}")?;
                    }
                }
                if let Some(a) = view["actions"].as_array().and_then(|l| l.last()) {
                    let mut text = String::new();
                    render_action(a, &mut text);
                    write!(out, "{text}")?;
                }
                if finished(&view) {
                    for step in view["next_steps"].as_array().into_iter().flatten() {
                        writeln!(out, "  next: {}", opt(step))?;
                    }
                }
            }
            out.flush()?;
            last = print;
        }
        if finished(&view) {
            return Ok(());
        }
        if timeout.is_some_and(|t| start.elapsed() >= t) {
            if !json_lines {
                writeln!(out, "watch timeout reached; the run was not affected")?;
            }
            return Ok(());
        }
        std::thread::sleep(interval);
    }
}
