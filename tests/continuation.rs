#![cfg(target_os = "macos")]
//! Linked continuation runs, against real temporary Git repositories and real controller runs
//! of a deterministic command fixture. No provider is used.
use serde_json::Value;
use simon_says::{
    continuation::{self, Expected, Plan, Request},
    controller,
    routing::Status,
    store::RunStore,
    Snapshot,
};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

// Concurrent fork/exec in sibling tests can briefly share an open run lock; serialize.
static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
fn serial() -> std::sync::MutexGuard<'static, ()> {
    TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}
const ACT: &str = r#"#!/usr/bin/env python3
import json, os, sys
from pathlib import Path
mode = sys.argv[1] if len(sys.argv) > 1 else "ok"
p = json.loads(Path(os.environ["SIMON_PACKET"]).read_text())
def out(outcome, report, inspected=None):
    print(json.dumps({"action_id": p["action_id"], "outcome": outcome, "report": report,
                      "candidate_commit": None, "inspected_commit": inspected}))
gate, stage = p["gate"], p["stage"]
if gate == "unblocker":
    out("blocked" if mode == "stuck" else "retry", "unblock")
elif gate == "reviewer":
    out("changes_required" if mode == "reject" else "pass", "review", p["candidate_commit"])
elif stage == "prepare":
    Path("prepared.json").write_text('{"trials": 3}\n')
    out("complete", "prepared")
else:
    if mode == "fail" or (mode == "flaky" and not p["feedback"]):
        out("blocked", "collector failed")
        sys.exit(0)
    if mode == "tamper":
        Path("prepared.json").write_text('{"trials": 99}\n')
    n = json.loads(Path("prepared.json").read_text())["trials"]
    Path("collected.json").write_text(json.dumps({"trials": n, "context_seen": p["run_context"] is not None}) + "\n")
    out("complete", "collected")
"#;
const PREPARED_SCHEMA: &str = r#"{"type":"object","required":["trials"],"properties":{"trials":{"type":"integer","minimum":1}},"additionalProperties":false}"#;
const COLLECTED_SCHEMA: &str = r#"{"type":"object","required":["trials","context_seen"],"properties":{"trials":{"type":"integer"},"context_seen":{"type":"boolean"}},"additionalProperties":false}"#;
const CONTEXT: &str = "Original study question: which deck list wins?\n";

fn git(repo: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}
fn parent_template(collect: &str) -> String {
    let (collect_roles, collect_stage) = match collect {
        "reject" => (
            "[roles.cw]\nkind = \"command\"\nargv = [\"python3\", \"act.py\"]\n[roles.cr]\nkind = \"command\"\nargv = [\"python3\", \"act.py\", \"reject\"]\n",
            "worker = \"cw\"\nreviewer = \"cr\"\nmax_review_cycles = 1\n",
        ),
        _ => (
            "[roles.cw]\nkind = \"command\"\nargv = [\"python3\", \"act.py\", \"fail\"]\n",
            "worker = \"cw\"\n",
        ),
    };
    format!(
        r#"schema_version = 1
name = "study-v1"
start = "prepare"
[roles.w]
kind = "command"
argv = ["python3", "act.py"]
[roles.r]
kind = "command"
argv = ["python3", "act.py"]
{collect_roles}
[stages.prepare]
worker = "w"
reviewer = "r"
instructions = "inst.md"
outputs = ["prepared.json"]
output_schema = "prepared.schema.json"
on_pass = "collect"
approval_required = true
max_review_cycles = 2
[stages.collect]
{collect_stage}instructions = "inst.md"
inputs = ["prepared.json"]
outputs = ["collected.json"]
output_schema = "collected.schema.json"
on_pass = "complete"
"#
    )
}
fn successor_template(worker_mode: &str, contract: &str) -> String {
    format!(
        r#"schema_version = 1
name = "study-v2"
start = "collect"
frozen_project_files = ["prepared.json"]
[roles.w]
kind = "command"
argv = ["python3", "act.py"{worker_mode}]
[roles.r]
kind = "command"
argv = ["python3", "act.py"]
[roles.u]
kind = "command"
argv = ["python3", "act.py"]
[stages.collect]
worker = "w"
reviewer = "r"
unblocker = "u"
instructions = "inst.md"
inputs = ["prepared.json"]
outputs = ["collected.json"]
output_schema = "collected.schema.json"
on_pass = "complete"
approval_required = true
max_review_cycles = 2
{contract}"#
    )
}
const CONTRACT: &str = r#"[continuation]
parent_workflow = "study-v1"
[[continuation.reuse]]
id = "prepared"
source_stage = "prepare"
target_stage = "collect"
path = "prepared.json"
schema = "prepared.schema.json"
"#;

struct Fx {
    _tmp: tempfile::TempDir,
    repo: PathBuf,
    parent: PathBuf,
    revised: PathBuf,
    template_path: PathBuf,
    checkpoint: String,
}
impl Fx {
    fn new(collect: &str) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir(&repo).unwrap();
        fs::write(repo.join("act.py"), ACT).unwrap();
        fs::write(repo.join("inst.md"), "Do the stage.\n").unwrap();
        fs::write(repo.join("prepared.schema.json"), PREPARED_SCHEMA).unwrap();
        fs::write(repo.join("collected.schema.json"), COLLECTED_SCHEMA).unwrap();
        fs::write(repo.join("parent.toml"), parent_template(collect)).unwrap();
        git(&repo, &["init", "-q"]);
        git(&repo, &["config", "user.name", "Fixture"]);
        git(&repo, &["config", "user.email", "fixture@example.invalid"]);
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-qm", "baseline"]);
        let ctx = tmp.path().join("context.md");
        fs::write(&ctx, CONTEXT).unwrap();
        let parent = tmp.path().join("parent-run");
        controller::initialize_with_context(&repo.join("parent.toml"), &repo, &parent, Some(&ctx))
            .unwrap();
        let record = controller::execute(&parent).unwrap();
        assert_eq!(record.state.status, Status::AwaitingApproval);
        let pending = record.state.pending_approval.clone().unwrap();
        controller::approve(
            &parent,
            &pending.commit,
            &record.snapshot_digest,
            &pending.approval_id,
            None,
        )
        .unwrap();
        let record = controller::execute(&parent).unwrap();
        assert_eq!(record.state.status, Status::Stopped);
        let revised = tmp.path().join("revised");
        fs::create_dir(&revised).unwrap();
        fs::write(revised.join("inst.md"), "Do the revised stage.\n").unwrap();
        fs::write(revised.join("prepared.schema.json"), PREPARED_SCHEMA).unwrap();
        fs::write(revised.join("collected.schema.json"), COLLECTED_SCHEMA).unwrap();
        let template_path = revised.join("successor.toml");
        let fx = Self {
            _tmp: tmp,
            repo,
            parent,
            revised,
            template_path,
            checkpoint: record.state.accepted_commit,
        };
        fx.template("flaky", CONTRACT);
        fx
    }
    fn template(&self, worker_mode: &str, contract: &str) -> PathBuf {
        let mode = if worker_mode == "ok" {
            String::new()
        } else {
            format!(", \"{worker_mode}\"")
        };
        let path = self.revised.join("successor.toml");
        fs::write(&path, successor_template(&mode, contract)).unwrap();
        path
    }
    fn run_dir(&self, name: &str) -> PathBuf {
        self._tmp.path().join(name)
    }
    fn request<'a>(&'a self, evidence: &'a [String], reason: &'a str) -> Request<'a> {
        Request {
            parent: &self.parent,
            template: &self.template_path,
            checkpoint: &self.checkpoint,
            evidence,
            reason,
        }
    }
}
fn ids() -> Vec<String> {
    vec!["prepared".into()]
}
fn expected(plan: &Plan) -> Expected<'_> {
    Expected {
        parent_run_id: &plan.parent_run_id,
        parent_digest: &plan.parent_snapshot_digest,
        successor_digest: &plan.successor_snapshot_digest,
        plan_digest: &plan.plan_digest,
    }
}
/// Every file below `root`, by relative path.
fn tree(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(base, &path, out);
            } else {
                out.insert(
                    path.strip_prefix(base).unwrap().to_owned(),
                    fs::read(&path).unwrap(),
                );
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}
fn err(result: anyhow::Result<impl std::fmt::Debug>) -> String {
    format!("{:#}", result.unwrap_err())
}
fn cli(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_simon-says"))
        .args(args)
        .output()
        .unwrap()
}
fn packet(run: &Path, action: &str) -> Value {
    serde_json::from_slice(&fs::read(run.join("actions").join(action).join("packet.json")).unwrap())
        .unwrap()
}

#[test]
fn preview_explains_reuse_and_creates_nothing() {
    let _guard = serial();
    let fx = Fx::new("fail");
    let before = tree(&fx.parent);
    let ev = ids();
    let plan = continuation::preview(&fx.request(&ev, "collector bug fixed")).unwrap();
    assert_eq!(plan.checkpoint, fx.checkpoint);
    assert_eq!(plan.parent_workflow, "study-v1");
    assert_eq!(plan.successor_workflow, "study-v2");
    assert_ne!(plan.parent_snapshot_digest, plan.successor_snapshot_digest);
    assert_eq!(plan.evidence.len(), 1);
    assert_eq!(plan.evidence[0].path, "prepared.json");
    assert!(plan.reused.iter().any(|r| r.contains("prepared.json")));
    assert!(plan.not_inherited.iter().any(|r| r.contains("approvals")));
    assert!(plan
        .will_execute_again
        .iter()
        .any(|r| r.contains("collect")));
    assert_eq!(
        plan.unreconciled_parent_actions.len(),
        1,
        "{:?}",
        plan.unreconciled_parent_actions
    );
    assert_eq!(
        tree(&fx.parent),
        before,
        "preview must not touch the parent"
    );
    assert!(!fx.run_dir("child").exists());
    // Deterministic: the same inputs give the same digest; a different reason does not.
    assert_eq!(
        continuation::preview(&fx.request(&ev, "collector bug fixed"))
            .unwrap()
            .plan_digest,
        plan.plan_digest
    );
    assert_ne!(
        continuation::preview(&fx.request(&ev, "another reason"))
            .unwrap()
            .plan_digest,
        plan.plan_digest
    );
}

#[test]
fn successor_runs_normal_gates_receives_context_and_evidence_and_completes() {
    let _guard = serial();
    let fx = Fx::new("fail");
    let before = tree(&fx.parent);
    let parent_record = RunStore::read_status(&fx.parent).unwrap();
    let ev = ids();
    let request = fx.request(&ev, "collector fixed");
    let plan = continuation::preview(&request).unwrap();
    let child = fx.run_dir("child");
    let record = continuation::create(&request, &child, &expected(&plan), true).unwrap();
    assert_eq!(record.state.status, Status::Ready);
    assert_eq!(record.state.stage, "collect");
    assert_eq!(record.state.accepted_commit, fx.checkpoint);
    assert_eq!(record.state.stage_transitions, 0);
    assert!(record.state.approvals.is_empty() && record.state.pending_approval.is_none());
    assert_eq!(record.snapshot_digest, plan.successor_snapshot_digest);
    assert_ne!(record.run_id, parent_record.run_id);

    // The first action gets the original task context and the verified evidence.
    let record = controller::execute(&child).unwrap();
    assert_eq!(
        record.state.status,
        Status::AwaitingApproval,
        "{:?}",
        record.state.stop_reason
    );
    let first = packet(&child, "action-0");
    assert_eq!(first["stage"], "collect");
    assert_eq!(first["gate"], "worker");
    assert_eq!(first["run_context"], CONTEXT);
    assert_eq!(first["baseline_commit"], fx.checkpoint);
    assert_eq!(first["template_digest"], plan.successor_snapshot_digest);
    assert_eq!(first["continuation"]["parent_run_id"], parent_record.run_id);
    assert_eq!(
        first["continuation"]["parent_snapshot_digest"],
        plan.parent_snapshot_digest
    );
    assert_eq!(first["continuation"]["checkpoint"], fx.checkpoint);
    assert_eq!(first["continuation"]["reason"], "collector fixed");
    assert_eq!(first["continuation_evidence"][0]["path"], "prepared.json");
    assert_eq!(
        first["continuation_evidence"][0]["content"],
        "{\"trials\": 3}\n"
    );
    assert_eq!(
        first["continuation_evidence"][0]["sha256"],
        plan.evidence[0].sha256
    );
    // The flaky collector blocked, the unblocker retried it, a reviewer passed it, and the
    // normal approval gate still holds the run.
    assert_eq!(record.state.stage_transitions, 0);
    let pending = record.state.pending_approval.clone().unwrap();
    assert!(controller::execute(&child).is_err());
    controller::approve(
        &child,
        &pending.commit,
        &record.snapshot_digest,
        &pending.approval_id,
        None,
    )
    .unwrap();
    assert_eq!(
        RunStore::read_status(&child).unwrap().state.status,
        Status::Complete
    );
    assert_eq!(
        fs::read_to_string(child.join("worktree/collected.json")).unwrap(),
        "{\"trials\": 3, \"context_seen\": true}\n"
    );
    assert_eq!(
        tree(&fx.parent),
        before,
        "the parent run must stay byte-for-byte unchanged"
    );

    // Lineage is inspectable in status and trace (both digests, both run ids, evidence, reason).
    let status: Value =
        serde_json::from_slice(&cli(&["status", child.to_str().unwrap()]).stdout).unwrap();
    assert_eq!(
        status["continuation"]["parent_run_id"],
        parent_record.run_id
    );
    assert_eq!(
        status["continuation"]["evidence"][0]["blob_oid"],
        plan.evidence[0].blob_oid
    );
    assert_eq!(status["snapshot_digest"], plan.successor_snapshot_digest);
    let trace: Value =
        serde_json::from_slice(&cli(&["trace", child.to_str().unwrap(), "--json"]).stdout).unwrap();
    assert_eq!(
        trace["continuation"]["parent_snapshot_digest"],
        plan.parent_snapshot_digest
    );
    let text = String::from_utf8(cli(&["trace", child.to_str().unwrap()]).stdout).unwrap();
    assert!(
        text.contains("continuation of parent-run") && text.contains("reused evidence prepared"),
        "{text}"
    );
}

#[test]
fn cli_preview_then_create_requires_every_expected_value() {
    let _guard = serial();
    let fx = Fx::new("fail");
    let (parent, template, child) = (
        fx.parent.to_str().unwrap(),
        fx.revised.join("successor.toml"),
        fx.run_dir("cli-child"),
    );
    let template = template.to_str().unwrap();
    let common = [
        "--parent",
        parent,
        "--template",
        template,
        "--checkpoint",
        &fx.checkpoint,
        "--evidence",
        "prepared",
        "--reason",
        "fix",
    ];
    let preview = cli(&[&["continue", "preview"][..], &common].concat());
    assert!(
        preview.status.success(),
        "{}",
        String::from_utf8_lossy(&preview.stderr)
    );
    let plan: Value = serde_json::from_slice(&preview.stdout).unwrap();
    assert!(!child.exists());
    let args =
        |parent_run: &str, parent_digest: &str, successor: &str, plan_digest: &str, ack: bool| {
            let mut args: Vec<String> = ["continue", "create"]
                .iter()
                .chain(common.iter())
                .map(|s| s.to_string())
                .collect();
            for (flag, value) in [
                ("--run-dir", child.to_str().unwrap()),
                ("--expected-parent-run", parent_run),
                ("--expected-parent-digest", parent_digest),
                ("--expected-successor-digest", successor),
                ("--expected-plan", plan_digest),
            ] {
                args.extend([flag.to_owned(), value.to_owned()]);
            }
            if ack {
                args.push("--acknowledge-external-effects".into());
            }
            args
        };
    let get = |k: &str| plan[k].as_str().unwrap().to_owned();
    let run = |a: Vec<String>| cli(&a.iter().map(String::as_str).collect::<Vec<_>>());
    let (pr, pd, sd, pl) = (
        get("parent_run_id"),
        get("parent_snapshot_digest"),
        get("successor_snapshot_digest"),
        get("plan_digest"),
    );
    let bad = "0".repeat(64);
    for a in [
        args("other-run", &pd, &sd, &pl, true),
        args(&pr, &bad, &sd, &pl, true),
        args(&pr, &pd, &bad, &pl, true),
        args(&pr, &pd, &sd, &bad, true),
        args(&pr, &pd, &sd, &pl, false),
    ] {
        let output = run(a);
        assert!(!output.status.success());
        assert!(!child.exists(), "a refused affirmation must create nothing");
    }
    let output = run(args(&pr, &pd, &sd, &pl, true));
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        RunStore::read_status(&child).unwrap().state.status,
        Status::Ready
    );
}

#[test]
fn wrong_checkpoint_candidate_and_selection_are_rejected() {
    let _guard = serial();
    let fx = Fx::new("reject");
    let ev = ids();
    let plan = continuation::preview(&fx.request(&ev, "fix")).unwrap();
    let parent = RunStore::read_status(&fx.parent).unwrap();
    let candidate = parent
        .state
        .candidate_commit
        .clone()
        .expect("rejected parent keeps its candidate");
    assert_eq!(
        plan.unaccepted_parent_candidate.as_deref(),
        Some(candidate.as_str())
    );
    assert_ne!(candidate, fx.checkpoint);
    let baseline = git(&fx.repo, &["rev-parse", "HEAD"]);
    for wrong in [
        candidate.as_str(),
        baseline.as_str(),
        "deadbeef",
        &"0".repeat(40),
    ] {
        let request = Request {
            checkpoint: wrong,
            ..fx.request(&ev, "fix")
        };
        let message = err(continuation::preview(&request));
        assert!(
            message.contains("accepted checkpoint"),
            "{wrong}: {message}"
        );
    }
    for bad in [
        vec![],
        vec!["nope".to_string()],
        vec!["prepared".to_string(), "prepared".to_string()],
    ] {
        assert!(continuation::preview(&fx.request(&bad, "fix")).is_err());
    }
    assert!(continuation::preview(&fx.request(&ev, "  ")).is_err());
    // The successor starts at the accepted checkpoint; the candidate's file is not inherited.
    let child = fx.run_dir("child");
    continuation::create(&fx.request(&ev, "fix"), &child, &expected(&plan), true).unwrap();
    assert!(!child.join("worktree/collected.json").exists());
    assert_eq!(
        git(&child.join("worktree"), &["rev-parse", "HEAD"]),
        fx.checkpoint
    );
}

#[test]
fn contract_and_compatibility_failures_are_rejected() {
    let _guard = serial();
    let fx = Fx::new("fail");
    let ev = ids();
    let request = |fx: &Fx| continuation::preview(&fx.request(&ev, "fix"));
    // No contract at all.
    fx.template("ok", "");
    assert!(err(request(&fx)).contains("[continuation]"));
    // Wrong parent workflow name.
    fx.template("ok", &CONTRACT.replace("study-v1", "someone-else"));
    assert!(err(request(&fx)).contains("parent_workflow"));
    // The contract's source stage did not produce the accepted checkpoint.
    fx.template(
        "ok",
        &CONTRACT.replace("source_stage = \"prepare\"", "source_stage = \"collect\""),
    );
    assert!(err(request(&fx)).contains("produced by stage"));
    // The evidence path is not a declared output of the parent's source stage.
    fx.template(
        "ok",
        &CONTRACT.replace("path = \"prepared.json\"", "path = \"input.json\""),
    );
    assert!(err(request(&fx)).contains("input.json"));
    // Incompatible schema: the contract's schema differs from the parent's output schema.
    fx.template("ok", CONTRACT);
    fs::write(
        fx.revised.join("prepared.schema.json"),
        r#"{"type":"object"}"#,
    )
    .unwrap();
    assert!(err(request(&fx)).contains("incompatible"));
    fs::write(fx.revised.join("prepared.schema.json"), PREPARED_SCHEMA).unwrap();
    // Structural contract errors are caught when the workflow is loaded.
    for (contract, message) in [
        (CONTRACT.replace("target_stage = \"collect\"", "target_stage = \"missing\""), "target_stage"),
        (format!("{CONTRACT}[[continuation.reuse]]\nid = \"prepared\"\nsource_stage = \"prepare\"\ntarget_stage = \"collect\"\npath = \"other.json\"\nschema = \"prepared.schema.json\"\n"), "unique"),
        (CONTRACT.replace("path = \"prepared.json\"", "path = \"../prepared.json\""), "confined"),
    ] {
        fx.template("ok", &contract);
        assert!(err(Snapshot::create(&fx.revised.join("successor.toml"))).contains(message), "{message}");
    }
    let unfrozen = successor_template("", CONTRACT)
        .replace("frozen_project_files = [\"prepared.json\"]\n", "");
    fs::write(fx.revised.join("successor.toml"), unfrozen).unwrap();
    assert!(
        err(Snapshot::create(&fx.revised.join("successor.toml"))).contains("frozen_project_file")
    );
    // A continuation workflow cannot be started as an ordinary run.
    fx.template("ok", CONTRACT);
    let message = err(controller::initialize(
        &fx.revised.join("successor.toml"),
        &fx.repo,
        &fx.run_dir("plain"),
    ));
    assert!(message.contains("continue create"), "{message}");
    assert!(!fx.run_dir("plain").exists());
}

/// Commit a different tracked prepared.json on top of the accepted checkpoint and point the
/// parent's recorded state at it, simulating altered evidence behind an "accepted" record.
fn forge_checkpoint(fx: &Fx, content: &str) -> String {
    let blob = {
        let mut child = Command::new("git")
            .arg("-C")
            .arg(&fx.repo)
            .args(["hash-object", "-w", "--stdin"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        use std::io::Write;
        child
            .stdin
            .take()
            .unwrap()
            .write_all(content.as_bytes())
            .unwrap();
        String::from_utf8(child.wait_with_output().unwrap().stdout)
            .unwrap()
            .trim()
            .to_owned()
    };
    let index = fx._tmp.path().join("forge-index");
    let run = |args: &[&str]| {
        let output = Command::new("git")
            .arg("-C")
            .arg(&fx.repo)
            .env("GIT_INDEX_FILE", &index)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    run(&["read-tree", &fx.checkpoint]);
    run(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("100644,{blob},prepared.json"),
    ]);
    let tree = run(&["write-tree"]);
    let commit = run(&[
        "-c",
        "user.name=F",
        "-c",
        "user.email=f@example.invalid",
        "commit-tree",
        &tree,
        "-p",
        &fx.checkpoint,
        "-m",
        "forged",
    ]);
    let store = RunStore::open(&fx.parent).unwrap();
    let (mut record, _) = store.load().unwrap();
    record.state.accepted_commit = commit.clone();
    record
        .state
        .last_transition
        .as_mut()
        .unwrap()
        .reviewed_commit = commit.clone();
    for approval in &mut record.state.approvals {
        approval.commit = commit.clone();
    }
    store.save(&record).unwrap();
    commit
}

#[test]
fn evidence_that_violates_the_frozen_schema_is_rejected() {
    let _guard = serial();
    let fx = Fx::new("fail");
    let ev = ids();
    let forged = forge_checkpoint(&fx, "{\"trials\": \"many\"}\n");
    let request = Request {
        checkpoint: &forged,
        ..fx.request(&ev, "fix")
    };
    let message = err(continuation::preview(&request));
    assert!(message.contains("violates schema"), "{message}");
    let forged = forge_checkpoint(&fx, "not json");
    let request = Request {
        checkpoint: &forged,
        ..fx.request(&ev, "fix")
    };
    assert!(err(continuation::preview(&request)).contains("not JSON"));
}

#[test]
fn approval_bypass_and_unaccepted_provenance_are_rejected() {
    let _guard = serial();
    let fx = Fx::new("fail");
    let ev = ids();
    let store = RunStore::open(&fx.parent).unwrap();
    let (mut record, _) = store.load().unwrap();
    let approvals = std::mem::take(&mut record.state.approvals);
    store.save(&record).unwrap();
    drop(store);
    let message = err(continuation::preview(&fx.request(&ev, "fix")));
    assert!(message.contains("approval"), "{message}");
    let store = RunStore::open(&fx.parent).unwrap();
    record.state.approvals = approvals;
    record.state.last_transition = None;
    store.save(&record).unwrap();
    drop(store);
    assert!(err(continuation::preview(&fx.request(&ev, "fix"))).contains("no accepted transition"));
}

#[test]
fn active_uncertain_or_unacknowledged_parents_fail_closed() {
    let _guard = serial();
    let fx = Fx::new("fail");
    let ev = ids();
    let request = fx.request(&ev, "fix");
    let plan = continuation::preview(&request).unwrap();
    let child = fx.run_dir("child");
    // Missing acknowledgement.
    assert!(err(continuation::create(
        &request,
        &child,
        &expected(&plan),
        false
    ))
    .contains("acknowledge"));
    assert!(!child.exists());
    // An open parent (another controller or recovery) is refused by both commands.
    let held = RunStore::open(&fx.parent).unwrap();
    assert!(err(continuation::preview(&request)).contains("open by another process"));
    assert!(err(continuation::create(
        &request,
        &child,
        &expected(&plan),
        true
    ))
    .contains("open by another process"));
    drop(held);
    // Uncertain statuses require reconciliation first.
    for status in [
        Status::Preparing,
        Status::Running,
        Status::ApprovalChecking,
        Status::AdoptionChecking,
        Status::Initializing,
    ] {
        let store = RunStore::open(&fx.parent).unwrap();
        let (mut record, _) = store.load().unwrap();
        let original = record.state.status;
        record.state.status = status;
        store.save(&record).unwrap();
        drop(store);
        let message = err(continuation::create(
            &request,
            &child,
            &expected(&plan),
            true,
        ));
        assert!(
            message.contains("active or uncertain"),
            "{status:?}: {message}"
        );
        assert!(!child.exists());
        let store = RunStore::open(&fx.parent).unwrap();
        record.state.status = original;
        store.save(&record).unwrap();
    }
    // A parent that changed after the preview cannot be affirmed with the old plan.
    let store = RunStore::open(&fx.parent).unwrap();
    let (mut record, _) = store.load().unwrap();
    record.state.stop_reason = Some("changed after preview".into());
    store.save(&record).unwrap();
    drop(store);
    assert!(err(continuation::create(
        &request,
        &child,
        &expected(&plan),
        true
    ))
    .contains("plan digest differs"));
    assert!(!child.exists());
}

#[test]
fn interrupted_creation_recovers_and_retries_never_rebind() {
    let _guard = serial();
    let fx = Fx::new("fail");
    let ev = ids();
    let request = fx.request(&ev, "fix");
    let plan = continuation::preview(&request).unwrap();
    let child = fx.run_dir("child");
    // Interrupted after the durable reservation, before any checkout.
    drop(continuation::reserve(&request, &child, &expected(&plan), true).unwrap());
    let reserved = tree(&child);
    assert_eq!(
        RunStore::read_status(&child).unwrap().state.status,
        Status::Initializing
    );
    assert!(!child.join("worktree").exists());
    assert!(
        controller::execute(&child).is_err(),
        "an initializing run cannot be resumed"
    );
    // Retrying the same destination, identically or not, changes nothing.
    let message = err(continuation::create(
        &request,
        &child,
        &expected(&plan),
        true,
    ));
    assert!(
        message.contains("already exists") && message.contains("recover-init"),
        "{message}"
    );
    let other = fx.request(&ev, "a different reason");
    let other_plan = continuation::preview(&other).unwrap();
    assert!(err(continuation::create(
        &other,
        &child,
        &expected(&other_plan),
        true
    ))
    .contains("different run"));
    assert_eq!(tree(&child), reserved);
    // The verified intent completes it; lineage and digest are those that were affirmed.
    controller::recover_initialization(&child, false, false, false).unwrap();
    let record = RunStore::read_status(&child).unwrap();
    assert_eq!(record.state.status, Status::Ready);
    assert_eq!(record.state.accepted_commit, fx.checkpoint);
    assert_eq!(record.snapshot_digest, plan.successor_snapshot_digest);
    let finished = tree(&child);
    let message = err(continuation::create(
        &request,
        &child,
        &expected(&plan),
        true,
    ));
    assert!(message.contains("already exists"), "{message}");
    assert!(err(continuation::create(
        &other,
        &child,
        &expected(&other_plan),
        true
    ))
    .contains("different run"));
    assert_eq!(tree(&child), finished, "retries must not alter the run");
    assert!(err(continuation::create(
        &request,
        &fx.run_dir("child"),
        &expected(&plan),
        false
    ))
    .contains("acknowledge"));
}

#[test]
fn interrupted_checkout_is_adopted_only_with_matching_lineage() {
    let _guard = serial();
    let fx = Fx::new("fail");
    let ev = ids();
    let request = fx.request(&ev, "fix");
    let plan = continuation::preview(&request).unwrap();
    let child = fx.run_dir("child");
    drop(continuation::reserve(&request, &child, &expected(&plan), true).unwrap());
    // Simulate a crash during checkout: phase creating, checkout present.
    let store = RunStore::open(&child).unwrap();
    let (mut record, _) = store.load().unwrap();
    let mut intent: simon_says::git::InitializationIntent =
        serde_json::from_value(record.worktree.clone()).unwrap();
    intent.phase = simon_says::git::InitializationPhase::Creating;
    record.worktree = serde_json::to_value(&intent).unwrap();
    store.save(&record).unwrap();
    drop(store);
    intent.create(&child).unwrap();
    // A baseline that disagrees with the affirmed checkpoint is refused.
    let store = RunStore::open(&child).unwrap();
    let mut forged = intent.clone();
    forged.baseline = git(&fx.repo, &["rev-parse", "HEAD"]);
    let good = record.worktree.clone();
    record.worktree = serde_json::to_value(&forged).unwrap();
    store.save(&record).unwrap();
    drop(store);
    assert!(err(controller::recover_initialization(
        &child, true, false, true
    ))
    .contains("does not match"));
    let store = RunStore::open(&child).unwrap();
    record.worktree = good;
    store.save(&record).unwrap();
    drop(store);
    assert!(
        controller::recover_initialization(&child, false, false, false).is_err(),
        "uncertain checkout needs acknowledgement"
    );
    controller::recover_initialization(&child, true, false, true).unwrap();
    assert_eq!(
        RunStore::read_status(&child).unwrap().state.accepted_commit,
        fx.checkpoint
    );
}

#[test]
fn concurrent_creation_has_exactly_one_winner() {
    let _guard = serial();
    let fx = Fx::new("fail");
    let ev = ids();
    let plan = continuation::preview(&fx.request(&ev, "fix")).unwrap();
    let child = fx.run_dir("child");
    let results: Vec<bool> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..2)
            .map(|_| {
                scope.spawn(|| {
                    let request = fx.request(&ev, "fix");
                    continuation::create(&request, &child, &expected(&plan), true).is_ok()
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    assert_eq!(results.iter().filter(|ok| **ok).count(), 1, "{results:?}");
    let record = RunStore::read_status(&child).unwrap();
    assert_eq!(record.state.status, Status::Ready);
    assert_eq!(record.snapshot_digest, plan.successor_snapshot_digest);
}

#[test]
fn successor_cannot_alter_reused_evidence_and_reset_resume_are_safe() {
    let _guard = serial();
    let fx = Fx::new("fail");
    let ev = ids();
    // A collector that rewrites the reused evidence is stopped by the frozen-file check.
    fx.template("tamper", CONTRACT);
    let request = fx.request(&ev, "fix");
    let plan = continuation::preview(&request).unwrap();
    let child = fx.run_dir("tamper");
    continuation::create(&request, &child, &expected(&plan), true).unwrap();
    let message = err(controller::execute(&child));
    assert!(
        message.contains("frozen authority file changed"),
        "{message}"
    );
    let record = RunStore::read_status(&child).unwrap();
    assert_ne!(record.state.status, Status::Complete);
    assert_eq!(record.state.accepted_commit, fx.checkpoint);
    assert!(record.state.approvals.is_empty());
    // Reset restores the checkpoint and the run then fails again for the same reason.
    controller::reset(&child, true).unwrap();
    assert_eq!(
        fs::read_to_string(child.join("worktree/prepared.json")).unwrap(),
        "{\"trials\": 3}\n"
    );
    assert!(controller::execute(&child).is_err());

    // A collector that always fails stops after its single unblocker retry; reset and resume
    // work at the inherited checkpoint and the run still has no inherited approval.
    fx.template("fail", CONTRACT);
    let request = fx.request(&ev, "fix again");
    let plan = continuation::preview(&request).unwrap();
    let child = fx.run_dir("fail");
    continuation::create(&request, &child, &expected(&plan), true).unwrap();
    let record = controller::execute(&child).unwrap();
    assert_eq!(record.state.status, Status::Stopped);
    controller::reset(&child, true).unwrap();
    assert_eq!(
        RunStore::read_status(&child).unwrap().state.status,
        Status::Ready
    );
    assert_eq!(
        controller::execute(&child).unwrap().state.status,
        Status::Stopped
    );
    assert_eq!(
        RunStore::read_status(&child).unwrap().state.accepted_commit,
        fx.checkpoint
    );
}

#[test]
fn source_checkout_must_be_clean() {
    let _guard = serial();
    let fx = Fx::new("fail");
    let ev = ids();
    let request = fx.request(&ev, "fix");
    let plan = continuation::preview(&request).unwrap();
    fs::write(fx.repo.join("act.py"), "# dirty\n").unwrap();
    let child = fx.run_dir("child");
    assert!(err(continuation::create(
        &request,
        &child,
        &expected(&plan),
        true
    ))
    .contains("clean"));
    assert!(!child.exists());
}

#[test]
fn destination_inside_or_named_like_the_parent_is_refused_before_writing() {
    let _guard = serial();
    let fx = Fx::new("fail");
    let ev = ids();
    let request = fx.request(&ev, "fix");
    let plan = continuation::preview(&request).unwrap();
    let before = tree(&fx.parent);
    let link = fx.run_dir("link-into-parent");
    std::os::unix::fs::symlink(fx.parent.join("actions"), &link).unwrap();
    let id = plan.parent_run_id.clone();
    let elsewhere = fx.run_dir("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    for dest in [
        fx.parent.join("worktree/successor"),
        fx.parent.join("actions/successor"),
        fx.parent.join("new-dir"),
        link.join("successor"),
        link.clone(),
        fx.parent.clone(),
        fx.parent.join("../parent-run/inside"),
        elsewhere.join(&id),
        fx.run_dir(&id),
    ] {
        let message = err(continuation::create(
            &request,
            &dest,
            &expected(&plan),
            true,
        ));
        assert!(
            message.contains("inside the parent")
                || message.contains("parent run")
                || message.contains("already"),
            "{}: {message}",
            dest.display()
        );
        assert_eq!(
            tree(&fx.parent),
            before,
            "{} wrote into the parent",
            dest.display()
        );
    }
    assert!(!fx.parent.join("worktree/successor").exists() && !fx.parent.join("new-dir").exists());
    // A safe sibling still works, and the persisted lineage names the canonical parent.
    let child = fx.run_dir("child");
    continuation::create(&request, &child, &expected(&plan), true).unwrap();
    let lineage = RunStore::read_verified(&child)
        .unwrap()
        .1
        .continuation
        .unwrap();
    assert_eq!(lineage.parent_run_dir, fx.parent.canonicalize().unwrap());
}

#[test]
fn approval_must_belong_to_the_accepting_review_action() {
    let _guard = serial();
    let fx = Fx::new("fail");
    let ev = ids();
    let store = RunStore::open(&fx.parent).unwrap();
    let (mut record, _) = store.load().unwrap();
    record.state.approvals[0].review_action = "action-99".into();
    store.save(&record).unwrap();
    drop(store);
    assert!(err(continuation::preview(&fx.request(&ev, "fix"))).contains("approval"));
}

#[test]
fn preview_binds_parent_location_next_action_and_later_actions() {
    let _guard = serial();
    let fx = Fx::new("fail");
    let ev = ids();
    let request = fx.request(&ev, "fix");
    let plan = continuation::preview(&request).unwrap();
    assert_eq!(plan.parent_run_dir, fx.parent.canonicalize().unwrap());
    // A later action appearing (as after a reset and another attempt) changes the plan even
    // when the serialized state is otherwise the same.
    fs::create_dir(fx.parent.join("actions/action-9")).unwrap();
    let changed = continuation::preview(&request).unwrap();
    assert_ne!(changed.plan_digest, plan.plan_digest);
    assert!(changed
        .unreconciled_parent_actions
        .contains(&"action-9".to_string()));
    let child = fx.run_dir("child");
    assert!(err(continuation::create(
        &request,
        &child,
        &expected(&plan),
        true
    ))
    .contains("plan digest differs"));
    fs::remove_dir(fx.parent.join("actions/action-9")).unwrap();
    // The action counter alone is also bound.
    let store = RunStore::open(&fx.parent).unwrap();
    let (mut record, _) = store.load().unwrap();
    record.next_action += 3;
    store.save(&record).unwrap();
    drop(store);
    assert_ne!(
        continuation::preview(&request).unwrap().plan_digest,
        plan.plan_digest
    );
    assert!(!child.exists());
}

#[test]
fn the_full_declared_evidence_set_and_a_start_stage_binding_are_required() {
    let _guard = serial();
    let fx = Fx::new("fail");
    let second = "[[continuation.reuse]]\nid = \"other\"\nsource_stage = \"prepare\"\ntarget_stage = \"collect\"\npath = \"other.json\"\nschema = \"prepared.schema.json\"\n";
    let template = fx.revised.join("successor.toml");
    let two = successor_template("", &format!("{CONTRACT}{second}"))
        .replace(
            "frozen_project_files = [\"prepared.json\"]",
            "frozen_project_files = [\"prepared.json\", \"other.json\"]",
        )
        .replace(
            "inputs = [\"prepared.json\"]",
            "inputs = [\"prepared.json\", \"other.json\"]",
        );
    fs::write(&template, two).unwrap();
    for partial in [
        vec!["prepared".to_string()],
        vec!["other".to_string()],
        vec![
            "other".to_string(),
            "prepared".to_string(),
            "prepared".to_string(),
        ],
    ] {
        let message = err(continuation::preview(&fx.request(&partial, "fix")));
        assert!(
            message.contains("full declared evidence set") || message.contains("selected twice"),
            "{message}"
        );
    }
    // Order does not matter: the full set passes selection and reaches per-file verification.
    let message = err(continuation::preview(
        &fx.request(&["other".to_string(), "prepared".to_string()], "fix"),
    ));
    assert!(message.contains("other.json"), "{message}");
    // The start stage must receive at least one reused evidence file.
    let gated = successor_template("", &format!("[stages.gate]\nworker = \"w\"\ninstructions = \"inst.md\"\non_pass = \"collect\"\n{CONTRACT}"))
        .replace("start = \"collect\"", "start = \"gate\"");
    fs::write(&template, gated).unwrap();
    let message = err(continuation::preview(&fx.request(&ids(), "fix")));
    assert!(message.contains("start stage"), "{message}");
}
