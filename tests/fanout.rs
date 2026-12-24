#![cfg(unix)]
//! Coordinator-led fan-out and agent communication through the real CLI, offline.
//! Deterministic scripts stand in for models; see examples/fanout-offline.
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    time::{Duration, Instant},
};

struct Env {
    _t: tempfile::TempDir,
    project: PathBuf,
    run: PathBuf,
    log: PathBuf,
    flag: PathBuf,
    path: String,
}
fn git(repo: &Path, args: &[&str]) -> String {
    let o = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8(o.stdout).unwrap().trim().to_string()
}
fn setup(behavior: &str, workers: u32, peers: bool) -> Env {
    let t = tempfile::tempdir().unwrap();
    let project = t.path().join("project");
    fs::create_dir(&project).unwrap();
    for e in fs::read_dir("examples/fanout-offline").unwrap() {
        let e = e.unwrap();
        if e.file_name() != "README.md" {
            fs::copy(e.path(), project.join(e.file_name())).unwrap();
        }
    }
    let log = t.path().join("log.txt");
    let flag = t.path().join("fail.flag");
    fs::write(
        project.join("scenario.json"),
        json!({"behavior": behavior, "log": log, "fail_flag": flag}).to_string(),
    )
    .unwrap();
    fs::write(
        project.join("fanout-input.json"),
        json!({"workers": workers, "peers": peers}).to_string(),
    )
    .unwrap();
    git(&project, &["init", "-q"]);
    git(&project, &["config", "user.name", "T"]);
    git(&project, &["config", "user.email", "t@example.invalid"]);
    git(&project, &["add", "."]);
    git(&project, &["commit", "-qm", "baseline"]);
    let bin = Path::new(env!("CARGO_BIN_EXE_simon-says"))
        .parent()
        .unwrap();
    Env {
        run: t.path().join("run"),
        project,
        log,
        flag,
        path: format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
        _t: t,
    }
}
impl Env {
    fn cli(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_simon-says"))
            .args(args)
            .env("PATH", &self.path)
            .output()
            .unwrap()
    }
    fn run_args(&self) -> Vec<String> {
        let ctx = self._t.path().join("task.md");
        fs::write(&ctx, "Build the three-part pipeline.").unwrap();
        [
            "run".to_string(),
            self.project.join("workflow.toml").display().to_string(),
            "--project".into(),
            self.project.display().to_string(),
            "--run-dir".into(),
            self.run.display().to_string(),
            "--context".into(),
            ctx.display().to_string(),
        ]
        .to_vec()
    }
    fn start(&self) -> Output {
        let args = self.run_args();
        self.cli(&args.iter().map(String::as_str).collect::<Vec<_>>())
    }
    fn status(&self) -> Value {
        let o = self.cli(&["status", self.run.to_str().unwrap()]);
        serde_json::from_slice(&o.stdout).unwrap()
    }
    fn accepted(&self) -> String {
        self.status()["state"]["accepted_commit"]
            .as_str()
            .unwrap()
            .to_string()
    }
    fn group(&self) -> PathBuf {
        self.run.join("groups/fan-v0")
    }
    fn file(&self, path: &str) -> String {
        git(
            &self.project,
            &["show", &format!("{}:{path}", self.accepted())],
        )
    }
    fn log(&self) -> String {
        fs::read_to_string(&self.log).unwrap_or_default()
    }
    fn children(&self) -> usize {
        fs::read_dir(self.group().join("children"))
            .map(|d| d.count())
            .unwrap_or(0)
    }
    fn ledger(&self) -> Value {
        let o = self.cli(&[
            "coord",
            "inspect",
            "--group-dir",
            self.group().to_str().unwrap(),
        ]);
        serde_json::from_slice(&o.stdout).unwrap()
    }
    /// Why the run stopped: the controller's reason plus every action's reported text.
    fn stop_reason(&self) -> String {
        let mut text = format!("{}", self.status()["state"]["stop_reason"]);
        for d in fs::read_dir(self.run.join("actions"))
            .into_iter()
            .flatten()
            .flatten()
        {
            text += &fs::read_to_string(d.path().join("stdout.txt")).unwrap_or_default();
        }
        text
    }
    fn baseline(&self) -> String {
        git(&self.project, &["rev-parse", "HEAD"])
    }
}

#[test]
fn peer_and_coordinator_answers_change_results_during_editing() {
    let e = setup("normal", 3, true);
    let out = e.start();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(e.status()["state"]["status"], "complete");
    // w2's question reached w1 directly; the answer arrived after w2's local edit.
    let render = e.file("area-2/render.txt");
    assert!(
        render.contains("on missing: E_MISSING-typed(from w1)"),
        "{render}"
    );
    assert!(render.contains("draft_intact=True"), "{render}");
    // w3 asked only the coordinator; its answer came from the plan.
    assert!(e.file("area-3/tests.txt").contains("w1 owns area-1/"));
    let result: Value = serde_json::from_str(&e.file("fanout.json")).unwrap();
    assert_eq!(result["workers"], 3);
    assert_eq!(result["members"].as_array().unwrap().len(), 3);
    assert_eq!(e.children(), 3);
    // Evidence: one coordinator answer (w3's); the peer exchange was answered by w1.
    let ledger = e.ledger();
    assert_eq!(ledger["coordinator_calls"], 1);
    let rows = ledger["exchanges"].as_array().unwrap();
    let q = rows
        .iter()
        .find(|r| r["from"] == "w2" && r["to"] == "w1" && r["kind"] == "question")
        .unwrap();
    assert_eq!(q["disposition"], "answered");
    assert!(rows
        .iter()
        .any(|r| r["from"] == "w1" && r["reply_to"] == q["id"]));
    assert!(rows
        .iter()
        .all(|r| r["from"] != "w3" || r["to"] == "coordinator"));
    // Messages stay outside Git.
    let tree = git(&e.project, &["ls-tree", "-r", "--name-only", &e.accepted()]);
    assert!(!tree.contains("ledger"));
}

#[test]
fn peers_disabled_routes_the_same_question_to_the_coordinator() {
    let e = setup("peer_blocked", 3, false);
    assert!(e.start().status.success());
    assert_eq!(e.status()["state"]["status"], "complete");
    assert!(e.file("area-2/render.txt").contains("(from coordinator)"));
    assert!(e.log().contains("direct_send_exit=1"), "{}", e.log());
    let ledger = e.ledger();
    assert!(ledger["exchanges"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["from"] == "coordinator" || r["to"] == "coordinator"));
    assert_eq!(ledger["coordinator_calls"], 2);
}

#[test]
fn launches_exactly_the_requested_number_of_workers() {
    for n in [1u32, 2, 4] {
        let e = setup("normal", n, true);
        // At first dispatch every child must already have a registered checkout.
        let worker = e.project.join("child_worker.py");
        let script = fs::read_to_string(&worker).unwrap().replace(
            "log(\"dispatch\")",
            r#"root = pathlib.Path(os.environ["SIMON_COORD_DIR"]) / "children"
for child in range(1, json.loads(pathlib.Path("fanout-input.json").read_text())["workers"] + 1):
    state = json.loads((root / f"w{child}" / "state.json").read_text())
    assert state["state"]["status"] != "initializing"
    assert pathlib.Path(state["worktree"]["path"]).is_dir()
log("dispatch")"#,
        );
        fs::write(worker, script).unwrap();
        git(
            &e.project,
            &["commit", "-qam", "assert child startup order"],
        );
        assert!(e.start().status.success(), "n={n}: {}", e.stop_reason());
        assert_eq!(e.children(), n as usize);
        assert_eq!(e.log().matches("dispatch").count(), n as usize);
        assert_eq!(e.ledger()["workers"], n);
        if n == 4 {
            assert_eq!(e.file("area-4/done.txt"), "ok");
        }
    }
    let e = setup("normal", 7, true);
    assert!(!e.start().status.success());
    assert!(
        e.stop_reason().contains("workers must be 1 to 6"),
        "{}",
        e.stop_reason()
    );
    assert_eq!(e.children(), 0);
}

#[test]
fn invalid_plans_stop_before_any_worker_launches() {
    for (behavior, expect) in [
        ("overlap", "write ownership conflict"),
        ("wrong_count", "exactly 3 are required"),
        ("duplicate", "duplicate member id"),
        ("authority", "unknown field `argv`"),
        ("reserved", "protected or reserved path"),
    ] {
        let e = setup(behavior, 3, true);
        assert!(!e.start().status.success(), "{behavior}");
        assert!(
            e.stop_reason().contains(expect),
            "{behavior}: {}",
            e.stop_reason()
        );
        assert!(
            !e.group().join("group.json").exists(),
            "{behavior} froze a plan"
        );
        assert!(
            !e.log().contains("dispatch"),
            "{behavior} launched a worker"
        );
        assert_eq!(e.accepted(), e.baseline());
    }
    // A rejected plan gets one correction attempt with the problems named.
    let e = setup("wrong_count", 3, true);
    e.start();
    assert_eq!(e.log().matches("plan n=3").count(), 2);
    assert!(e.log().contains("problems=1"));
}

#[test]
fn out_of_scope_write_is_rejected_and_nothing_is_combined() {
    let e = setup("out_of_scope", 3, true);
    assert!(!e.start().status.success());
    assert!(
        e.stop_reason()
            .contains("w2 changed area-1/extra.txt outside its assignment"),
        "{}",
        e.stop_reason()
    );
    assert_eq!(e.accepted(), e.baseline());
}

#[test]
fn failed_worker_prevents_combination_and_keeps_other_evidence() {
    let e = setup("fail", 3, true);
    assert!(!e.start().status.success());
    assert!(
        e.stop_reason().contains("w3: child ended"),
        "{}",
        e.stop_reason()
    );
    let w1 = e.cli(&["status", e.group().join("children/w1").to_str().unwrap()]);
    assert!(String::from_utf8_lossy(&w1.stdout).contains("\"complete\""));
    assert_eq!(e.accepted(), e.baseline());
}

#[test]
fn incompatible_outputs_are_caught_on_the_combined_candidate() {
    let e = setup("incompatible", 3, true);
    assert!(!e.start().status.success());
    assert!(
        e.stop_reason()
            .contains("combined candidate failed its check"),
        "{}",
        e.stop_reason()
    );
    assert_eq!(e.accepted(), e.baseline());
}

#[test]
fn interrupted_collection_reconciles_without_duplicate_dispatch() {
    let e = setup("normal", 3, true);
    fs::write(&e.flag, "x").unwrap();
    assert!(!e.start().status.success());
    assert_eq!(
        e.log().matches("dispatch").count(),
        3,
        "{}",
        e.stop_reason()
    );
    fs::remove_file(&e.flag).unwrap();
    let run = e.run.to_str().unwrap();
    let r = e.cli(&["reset", run, "--acknowledge-external-effects"]);
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let r = e.cli(&["resume", run]);
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    assert_eq!(e.status()["state"]["status"], "complete");
    assert_eq!(
        e.log().matches("dispatch").count(),
        3,
        "completed children were redispatched"
    );
    assert_eq!(
        e.log().matches("plan n=3").count(),
        1,
        "frozen plan was replanned"
    );
    assert_eq!(e.children(), 3);
}

#[test]
fn cancelling_the_parent_stops_collection_and_keeps_evidence() {
    let e = setup("hang", 3, true);
    let args = e.run_args();
    let mut child = Command::new(env!("CARGO_BIN_EXE_simon-says"))
        .args(&args)
        .env("PATH", &e.path)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let start = Instant::now();
    let w3 = e.group().join("children/w3/state.json");
    while !fs::read_to_string(&w3)
        .unwrap_or_default()
        .contains("\"running\"")
    {
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "children never started"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    let action = e.status()["state"]["action_id"]
        .as_str()
        .unwrap()
        .to_string();
    let c = e.cli(&[
        "cancel",
        e.run.to_str().unwrap(),
        "--expected-action",
        &action,
    ]);
    assert!(c.status.success(), "{}", String::from_utf8_lossy(&c.stderr));
    child.wait().unwrap();
    assert_eq!(e.status()["state"]["status"], "stopped");
    assert_eq!(e.accepted(), e.baseline());
    assert!(e.group().join("group.json").exists());
    let child_state: Value = serde_json::from_str(&fs::read_to_string(&w3).unwrap()).unwrap();
    assert_eq!(child_state["state"]["status"], "stopped");
}

#[test]
fn native_roles_coordinate_and_receive_review_corrections() {
    use std::os::unix::fs::PermissionsExt;
    let mut e = setup("normal", 1, false);
    let fake = e._t.path().join("codex");
    fs::write(&fake, r#"#!/usr/bin/env python3
import json, os, pathlib, subprocess, sys
p = json.loads(pathlib.Path(os.environ["SIMON_PACKET"]).read_text())
prompt = sys.stdin.read()
assert "FROZEN PROFILE" in prompt
if p.get("mode") == "plan":
    result = {"assignments":[{"id":"writer","purpose":"write","owns":["result.txt"],"result":"result.txt"}]}
elif p.get("mode") == "answer":
    if "revise this" in p["task"]:
        correction = json.loads(p["task"].split("Review feedback on ")[1].split(": ", 1)[1])
        assert correction["role"] == "review" and correction["report"] == "revise this"
    result = {"answer":"corrected" if "revise this" in p["task"] else "first"}
else:
    assert "Fan-out assignment writer" in prompt
    reply = subprocess.check_output([os.environ["SIMON_BIN"],"coord","ask","--to","coordinator","--seconds","10"],input="Which version?",text=True)
    text = json.loads(reply)["body"]
    pathlib.Path("result.txt").write_text(text)
    result = {"action_id":p["action_id"],"outcome":"complete","report":text}
print(json.dumps({"type":"item.completed","item":{"type":"agent_message","text":json.dumps(result)}}))
print(json.dumps({"type":"turn.completed"}))
"#).unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
    e.path = format!("{}:{}", e._t.path().display(), e.path);
    fs::write(e.project.join("profile.md"), "FROZEN PROFILE").unwrap();
    fs::write(e.project.join("review.py"), r#"import json, os, pathlib
p = json.loads(pathlib.Path(os.environ["SIMON_PACKET"]).read_text())
ok = pathlib.Path("result.txt").read_text() == "corrected"
print(json.dumps(dict(action_id=p["action_id"], inspected_commit=p["candidate_commit"], outcome="pass" if ok else "changes_required", report="ok" if ok else "revise this")))
"#).unwrap();
    for (name, role) in [("workflow.toml", "planner"), ("child.toml", "worker")] {
        let path = e.project.join(name);
        let mut t: toml::Value = toml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        t["roles"][role] = toml::toml! { kind = "agent"
            adapter = "codex"
            profile = "profile.md"
        }
        .into();
        if role == "planner" {
            t["roles"].as_table_mut().unwrap().insert(
                "review".into(),
                toml::toml! { kind = "command"
                    argv = ["python3", "-B", "review.py"]
                }
                .into(),
            );
            let stage = t["stages"]["fan"].as_table_mut().unwrap();
            stage.insert("reviewer".into(), "review".into());
            stage.insert("max_review_cycles".into(), 2.into());
        }
        fs::write(path, toml::to_string(&t).unwrap()).unwrap();
    }
    git(&e.project, &["add", "."]);
    git(&e.project, &["commit", "-qm", "use offline native roles"]);
    let out = e.start();
    assert!(
        out.status.success(),
        "{} {}",
        String::from_utf8_lossy(&out.stderr),
        e.stop_reason()
    );
    assert_eq!(e.file("result.txt"), "corrected");
    assert!(e.run.join("groups/fan-v0-correction-1/group.json").exists());
    assert_eq!(e.status()["state"]["status"], "complete");
}

#[test]
fn existing_parallel_command_can_use_coord_without_a_planner() {
    let e = setup("normal", 2, true);
    fs::write(
        e.project.join("workflow.toml"),
        r#"
schema_version = 1
name = "fixed"
start = "parallel"
[roles.fixed]
kind = "command"
argv = ["python3", "-B", "fixed.py"]
[stages.parallel]
worker = "fixed"
instructions = "instructions.md"
on_pass = "complete"
"#,
    )
    .unwrap();
    fs::write(
        e.project.join("fixed.py"),
        r#"import json, os, pathlib, subprocess
p = json.loads(pathlib.Path(os.environ["SIMON_PACKET"]).read_text())
def call(*args, body=None):
    return json.loads(subprocess.check_output(["simon-says","coord",*args], text=True, input=body))
os.environ["SIMON_COORD_DIR"] = call("init","--roster","roster.json")["group_dir"]
os.environ["SIMON_COORD_MEMBER"] = "left"
call("send","--to","right",body="use version 2")
os.environ["SIMON_COORD_MEMBER"] = "right"
assert call("read")["messages"][0]["body"] == "use version 2"
print(json.dumps(dict(action_id=p["action_id"], outcome="complete", report="received")))
"#,
    )
    .unwrap();
    fs::write(
        e.project.join("roster.json"),
        json!([
            {"id":"left","purpose":"inspect","owns":[],"result":"version"},
            {"id":"right","purpose":"check","owns":[],"result":"report"}
        ])
        .to_string(),
    )
    .unwrap();
    git(&e.project, &["add", "."]);
    git(&e.project, &["commit", "-qm", "fixed parallel command"]);
    let out = e.start();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(e.status()["state"]["status"], "complete");
    assert!(!e.group().exists());
}

/// Rewrite a freshly initialized run as one frozen before the contract marker existed.
fn make_legacy(run: &Path) {
    use sha2::{Digest, Sha256};
    let read = |name: &str| -> Value {
        serde_json::from_slice(&fs::read(run.join(name)).unwrap()).unwrap()
    };
    let mut snapshot = read("snapshot.json");
    snapshot
        .as_object_mut()
        .unwrap()
        .remove("contract")
        .unwrap();
    let mut hash = Sha256::new();
    let mut part = |text: &str| {
        hash.update((text.len() as u64).to_be_bytes());
        hash.update(text.as_bytes());
    };
    part("");
    part(snapshot["template"].as_str().unwrap());
    for (name, content) in snapshot["files"].as_object().unwrap() {
        part(name);
        part(content.as_str().unwrap());
    }
    let context = snapshot["run_context"].as_str().unwrap();
    hash.update(b"\xffsimon-run-context-v1\0");
    hash.update((context.len() as u64).to_be_bytes());
    hash.update(context.as_bytes());
    let digest = format!("{:x}", hash.finalize());
    snapshot["sha256"] = digest.clone().into();
    let mut record = read("state.json");
    record["snapshot_digest"] = digest.into();
    fs::write(run.join("snapshot.json"), snapshot.to_string()).unwrap();
    fs::write(run.join("state.json"), record.to_string()).unwrap();
}

#[test]
fn legacy_parent_keeps_the_earlier_contract_for_old_and_unstarted_children() {
    let e = setup("normal", 4, true);
    let child = e.project.join("child.toml");
    let mut template = fs::read_to_string(&child).unwrap();
    template.push_str("inputs = [\"scenario.json\"]\nprotected_inputs = [\"scenario.json\"]\n");
    fs::write(&child, template).unwrap();
    git(&e.project, &["commit", "-qam", "legacy child"]);

    // A new run does not accept the removed fields.
    assert!(!e.start().status.success());
    assert!(e.stop_reason().contains("was removed") || e.children() == 0);
    assert_eq!(e.children(), 0);
    fs::remove_dir_all(&e.run).unwrap();
    git(&e.project, &["worktree", "prune"]);

    let ctx = e._t.path().join("task.md");
    simon_says::controller::initialize_with_context(
        &e.project.join("workflow.toml"),
        &e.project,
        &e.run,
        Some(&ctx),
    )
    .unwrap();
    make_legacy(&e.run);
    let run = e.run.to_str().unwrap();
    fs::write(&e.flag, "x").unwrap();
    assert!(!e.cli(&["resume", run]).status.success());
    assert_eq!(e.children(), 4);
    let frozen = fs::read_to_string(e.group().join("children/w4/snapshot.json")).unwrap();
    assert!(frozen.contains("protected_inputs") && !frozen.contains("\"contract\""));

    // Keep three finished children and make the fourth one not yet started.
    let w4 = e.group().join("children/w4");
    git(
        &e.project,
        &[
            "worktree",
            "remove",
            "--force",
            w4.join("worktree").to_str().unwrap(),
        ],
    );
    fs::remove_dir_all(&w4).unwrap();
    fs::remove_file(&e.flag).unwrap();
    let r = e.cli(&["reset", run, "--acknowledge-external-effects"]);
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let r = e.cli(&["resume", run]);
    assert!(r.status.success(), "{}", e.stop_reason());
    assert_eq!(e.status()["state"]["status"], "complete");
    assert_eq!(e.children(), 4);
    assert_eq!(e.log().matches("dispatch").count(), 5, "{}", e.log());
    assert_eq!(e.file("area-4/done.txt"), "ok");
}

#[test]
fn combine_refuses_to_overwrite_ignored_parent_files() {
    for path in ["area-1/parser.txt", "fanout.json"] {
        let e = setup("normal", 3, true);
        fs::write(&e.flag, "x").unwrap();
        assert!(!e.start().status.success());
        fs::remove_file(&e.flag).unwrap();
        let run = e.run.to_str().unwrap();
        let r = e.cli(&["reset", run, "--acknowledge-external-effects"]);
        assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
        // Ignore it only now, so the finished children could commit their own copies.
        fs::write(e.project.join(".git/info/exclude"), format!("/{path}\n")).unwrap();
        let kept = e.run.join("worktree").join(path);
        fs::create_dir_all(kept.parent().unwrap()).unwrap();
        fs::write(&kept, "precious").unwrap();
        assert!(!e.cli(&["resume", run]).status.success());
        assert!(
            e.stop_reason().contains("would overwrite"),
            "{}",
            e.stop_reason()
        );
        assert_eq!(fs::read_to_string(&kept).unwrap(), "precious");
        assert_eq!(e.accepted(), e.baseline());
        // Nothing else was combined first.
        assert!(!e.run.join("worktree/area-2/render.txt").exists());
    }
}
