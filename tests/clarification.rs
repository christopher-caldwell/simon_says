#![cfg(target_os = "macos")]
//! Real CLI round trips for operator clarification, with scripted roles and a fake Codex.
use serde_json::{json, Value};
use std::{
    fs,
    io::Write,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

// Behaviour is selected by environment so one script covers the negative cases.
const ROLE: &str = r##"
import json, os, pathlib, subprocess, sys
role = sys.argv[1]
p = json.loads(pathlib.Path(os.environ["SIMON_PACKET"]).read_text())
mode = os.environ.get("FAKE_MODE", "")
def git(*a):
    return subprocess.check_output(["git", "-c", "user.name=F", "-c", "user.email=f@example.invalid", *a], text=True).strip()
def reply(**r):
    print(json.dumps({"action_id": p["action_id"], "candidate_commit": None, "inspected_commit": None, **r}))
def commit(path, data):
    pathlib.Path(path).write_text(json.dumps(data) + "\n")
    git("add", "--", path); git("commit", "-qm", role)
    return git("rev-parse", "HEAD")
answers = p.get("clarification", {}).get("answers", [])
if role == "planner":
    if mode == "dirty":
        pathlib.Path("scribble.txt").write_text("x")
    if mode == "always" or (not answers and mode != "never"):
        reply(outcome="clarify", report="need input", question=f"question {len(answers)}")
    else:
        head = commit("plan.json", {"answer": answers[0]["answer"] if answers else None, "context": p["run_context"]})
        reply(outcome="complete", report="planned", candidate_commit=head)
elif role == "checker":
    if mode == "review-asks" and not answers:
        reply(outcome="clarify", report="need input", question="reviewer question")
    else:
        reply(outcome="pass", report="ok", inspected_commit=git("rev-parse", "HEAD"))
else:
    head = commit("final.json", {"saw_answers": answers})
    reply(outcome="complete", report="done", candidate_commit=head)
"##;
const FAKE_CODEX: &str = r##"#!/usr/bin/env python3
import json, os, pathlib, subprocess, sys
sys.stdin.read()
p = json.loads(pathlib.Path(os.environ["SIMON_PACKET"]).read_text())
out = subprocess.check_output(["python3", "-B", "role_action.py", p["role"]], text=True).strip()
print(json.dumps({"type": "thread.started", "thread_id": "11111111-1111-4111-8111-111111111111"}))
print(json.dumps({"type": "item.completed", "item": {"type": "agent_message", "text": out}}))
print(json.dumps({"type": "turn.completed"}))
"##;

struct Fx {
    _t: tempfile::TempDir,
    repo: PathBuf,
    root: PathBuf,
    path: String,
}
fn git(repo: &Path, args: &[&str]) {
    let o = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
}
fn fixture(agent: bool, planner_may_ask: bool) -> Fx {
    let t = tempfile::tempdir().unwrap();
    let repo = t.path().join("repo");
    let bin = t.path().join("bin");
    fs::create_dir(&repo).unwrap();
    fs::create_dir(&bin).unwrap();
    for item in fs::read_dir("examples/clarification").unwrap() {
        let item = item.unwrap();
        if item.file_name() != "README.md" {
            fs::copy(item.path(), repo.join(item.file_name())).unwrap();
        }
    }
    fs::write(repo.join("role_action.py"), ROLE).unwrap();
    let mut workflow = fs::read_to_string(repo.join("workflow.toml")).unwrap();
    // The reviewer may also ask in the review-asks case.
    workflow = workflow.replace(
        "argv = [\"python3\", \"-B\", \"role_action.py\", \"checker\"]",
        "argv = [\"python3\", \"-B\", \"role_action.py\", \"checker\"]\nclarification = true",
    );
    if !planner_may_ask {
        workflow = workflow.replace("clarification = true\n[roles.checker]", "[roles.checker]");
    }
    if agent {
        workflow = workflow
            .lines()
            .filter(|l| !l.starts_with("argv"))
            .map(|l| {
                if l.starts_with("kind") {
                    "kind = \"agent\"\nadapter = \"codex\"\nmodel = \"fixture\"\neffort = \"low\"\nprofile = \"profile.md\"".to_owned()
                } else {
                    l.to_owned()
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(repo.join("profile.md"), "Fixture profile\n").unwrap();
        let fake = bin.join("codex");
        fs::write(&fake, FAKE_CODEX).unwrap();
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
    }
    fs::write(repo.join("workflow.toml"), workflow).unwrap();
    git(&repo, &["init", "-q"]);
    git(&repo, &["config", "user.name", "Fixture"]);
    git(&repo, &["config", "user.email", "fixture@example.invalid"]);
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "baseline"]);
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let root = t.path().to_owned();
    Fx {
        _t: t,
        repo,
        root,
        path,
    }
}
impl Fx {
    fn cli(&self, args: &[&str], env: &[(&str, &str)], stdin: Option<&str>) -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_simon-says"));
        cmd.args(args)
            .env("PATH", &self.path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (k, v) in env {
            cmd.env(k, v);
        }
        let mut child = cmd.spawn().unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(stdin.unwrap_or("").as_bytes())
            .ok();
        child.wait_with_output().unwrap()
    }
    fn run_dir(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }
    fn start(&self, name: &str, env: &[(&str, &str)]) -> (PathBuf, Output) {
        let run = self.run_dir(name);
        let context = self.root.join("task.txt");
        fs::write(&context, "original question\n").unwrap();
        let out = self.cli(
            &[
                "run",
                self.repo.join("workflow.toml").to_str().unwrap(),
                "--project",
                self.repo.to_str().unwrap(),
                "--run-dir",
                run.to_str().unwrap(),
                "--context",
                context.to_str().unwrap(),
            ],
            env,
            None,
        );
        (run, out)
    }
}
fn ok(o: &Output) -> Value {
    assert!(
        o.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    serde_json::from_slice(&o.stdout).unwrap_or(Value::Null)
}
fn trace(fx: &Fx, run: &Path) -> Value {
    ok(&fx.cli(&["trace", run.to_str().unwrap(), "--json"], &[], None))
}
fn status(fx: &Fx, run: &Path) -> Value {
    ok(&fx.cli(&["status", run.to_str().unwrap()], &[], None))
}
fn packet(run: &Path, n: usize) -> Value {
    serde_json::from_slice(&fs::read(run.join(format!("actions/action-{n}/packet.json"))).unwrap())
        .unwrap()
}
fn answer(fx: &Fx, run: &Path, id: &str, text: &str) -> Output {
    fx.cli(
        &["answer", run.to_str().unwrap(), "--request", id, "--stdin"],
        &[],
        Some(text),
    )
}
fn pending(fx: &Fx, run: &Path) -> Value {
    trace(fx, run)["state"]["pending_clarification"].clone()
}

fn round_trip(agent: bool) {
    let fx = fixture(agent, true);
    let (run, out) = fx.start("run", &[]);
    ok(&out);
    let t = trace(&fx, &run);
    assert_eq!(t["state"]["status"], "awaiting_clarification");
    let p = &t["state"]["pending_clarification"];
    let id = p["request_id"].as_str().unwrap().to_owned();
    assert!(id.starts_with("clr-"));
    assert_eq!(p["action_id"], "action-0");
    assert_eq!(
        (p["role"].as_str(), p["author"].as_str()),
        (Some("planner"), Some("planner"))
    );
    assert_eq!(
        (p["stage"].as_str(), p["gate"].as_str()),
        (Some("plan"), Some("worker"))
    );
    assert_eq!(p["question"], "question 0");
    assert_eq!(
        status(&fx, &run)["state"]["pending_clarification"]["request_id"],
        id.as_str()
    );
    assert!(t["next_steps"][0].as_str().unwrap().contains(&id));
    // Nothing advanced, was approved, or was dispatched.
    let baseline = t["state"]["accepted_commit"].clone();
    assert!(t["state"]["candidate_commit"].is_null());
    assert_eq!(t["state"]["approvals"], 0);
    assert!(!run.join("actions/action-1").exists());
    // Resume refuses while the question is open and does not spin.
    assert!(!fx
        .cli(&["resume", run.to_str().unwrap()], &[], None)
        .status
        .success());
    assert!(!run.join("actions/action-1").exists());

    // Negative answers record nothing: stale/foreign id, empty, oversized.
    let (other, o) = fx.start("other", &[]);
    ok(&o);
    let other_id = pending(&fx, &other)["request_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(other_id, id);
    for (target, bad, text) in [
        (&run, other_id.as_str(), "x"),
        (&run, "clr-nope", "x"),
        (&run, id.as_str(), "  \n"),
        (&run, id.as_str(), &"a".repeat(16 * 1024 + 1)),
        (&other, id.as_str(), "x"),
    ] {
        assert!(!answer(&fx, target, bad, text).status.success());
        assert_eq!(
            status(&fx, target)["state"]["status"],
            "awaiting_clarification"
        );
    }

    // Two racing replies: exactly one is recorded.
    let (a, b) = std::thread::scope(|s| {
        let a = s.spawn(|| answer(&fx, &run, &id, "staging"));
        let b = s.spawn(|| answer(&fx, &run, &id, "production"));
        (a.join().unwrap(), b.join().unwrap())
    });
    assert_eq!(a.status.success() as u8 + b.status.success() as u8, 1);
    let winner = if a.status.success() {
        "staging"
    } else {
        "production"
    };
    let receipt = ok(if a.status.success() { &a } else { &b });
    assert_eq!(receipt["status"], "ready");
    assert!(!answer(&fx, &run, &id, "later").status.success()); // duplicate
    let s = status(&fx, &run);
    assert_eq!(s["state"]["status"], "ready");
    assert_eq!(s["state"]["clarifications"].as_array().unwrap().len(), 1);
    assert!(s["state"]["pending_clarification"].is_null());
    assert!(!run.join("actions/action-1").exists()); // answering runs nothing

    // Normal resume gives it to the same role on a fresh action; approval is still required.
    let resume = |request: &str| {
        fx.cli(
            &["resume", run.to_str().unwrap(), "--after-answer", request],
            &[],
            None,
        )
    };
    assert!(!resume(&other_id).status.success());
    assert!(!run.join("actions/action-1").exists());
    ok(&resume(&id));
    assert!(!resume(&id).status.success());
    let again = packet(&run, 1);
    assert_eq!(
        (again["role"].as_str(), again["gate"].as_str()),
        (Some("planner"), Some("worker"))
    );
    assert_eq!(again["clarification"]["answers"][0]["answer"], winner);
    assert_eq!(
        again["clarification"]["answers"][0]["question"],
        "question 0"
    );
    assert_eq!(again["run_context"], "original question\n");
    assert_eq!(packet(&run, 0)["run_context"], again["run_context"]);
    assert_ne!(again["action_id"], packet(&run, 0)["action_id"]);
    let s = status(&fx, &run);
    assert_eq!(s["state"]["status"], "awaiting_approval");
    assert_eq!(s["state"]["approvals"].as_array().unwrap().len(), 0);
    assert_ne!(s["state"]["accepted_commit"], baseline);
    assert_eq!(packet(&run, 2)["role"], "checker");
    assert_eq!(packet(&run, 2)["gate"], "reviewer");
    let plan: Value =
        serde_json::from_slice(&fs::read(run.join("worktree/plan.json")).unwrap()).unwrap();
    assert_eq!(plan["answer"], winner);
    assert_eq!(plan["context"], "original question\n");
    // A linear approval has no serialized route field.
    let human = fx.cli(&["trace", run.to_str().unwrap()], &[], None);
    assert!(human.status.success(), "{human:?}");
    assert!(String::from_utf8_lossy(&human.stdout).contains("pending approval: id="));
    let pending_approval = &s["state"]["pending_approval"];
    ok(&fx.cli(
        &[
            "approve",
            run.to_str().unwrap(),
            "--expected-approval",
            pending_approval["approval_id"].as_str().unwrap(),
            "--expected-commit",
            pending_approval["commit"].as_str().unwrap(),
            "--expected-digest",
            s["snapshot_digest"].as_str().unwrap(),
        ],
        &[],
        None,
    ));
    let done = status(&fx, &run);
    assert_eq!(done["state"]["status"], "complete");
    // The later stage and its role never saw the earlier role's answer.
    assert!(packet(&run, 3).get("clarification").is_none());
    let fin: Value =
        serde_json::from_slice(&fs::read(run.join("worktree/final.json")).unwrap()).unwrap();
    assert_eq!(fin["saw_answers"], json!([]));
    // The earlier request id can no longer be used.
    assert!(!answer(&fx, &run, &id, "late").status.success());
    // The audit log has the request and the answer's digest, never its text.
    let events = fs::read_to_string(run.join("events.jsonl")).unwrap();
    assert!(
        events.contains("clarification_requested") && events.contains("clarification_answered")
    );
    assert!(!events.contains(winner));
    assert!(
        fs::read_to_string(run.join("actions/action-0/outcome.json"))
            .unwrap()
            .contains("clarify")
    );
    assert_eq!(trace(&fx, &run)["actions"][0]["disposition"], "committed");
}
#[test]
fn command_role_round_trip_across_process_restarts() {
    round_trip(false);
}
#[test]
fn fake_codex_agent_round_trip() {
    round_trip(true);
}

#[test]
fn reviewer_question_keeps_candidate_and_review_identity() {
    let fx = fixture(false, true);
    let (run, out) = fx.start("run", &[("FAKE_MODE", "review-asks")]);
    ok(&out);
    // The Worker needs an answer first.
    let id = pending(&fx, &run)["request_id"]
        .as_str()
        .unwrap()
        .to_owned();
    ok(&answer(&fx, &run, &id, "staging"));
    ok(&fx.cli(
        &["resume", run.to_str().unwrap()],
        &[("FAKE_MODE", "review-asks")],
        None,
    ));
    let t = trace(&fx, &run);
    let p = &t["state"]["pending_clarification"];
    assert_eq!(
        (p["gate"].as_str(), p["role"].as_str()),
        (Some("reviewer"), Some("checker"))
    );
    let candidate = t["state"]["candidate_commit"].clone();
    assert!(candidate.is_string());
    let rid = p["request_id"].as_str().unwrap().to_owned();
    assert_ne!(rid, id);
    // The earlier Worker request id cannot answer the Reviewer's question.
    assert!(!answer(&fx, &run, &id, "x").status.success());
    ok(&answer(&fx, &run, &rid, "yes"));
    ok(&fx.cli(
        &["resume", run.to_str().unwrap()],
        &[("FAKE_MODE", "review-asks")],
        None,
    ));
    let s = status(&fx, &run);
    assert_eq!(s["state"]["status"], "awaiting_approval");
    assert_eq!(s["state"]["pending_approval"]["commit"], candidate);
    let review = packet(&run, 3);
    assert_eq!(review["gate"], "reviewer");
    assert_eq!(review["clarification"]["answers"][0]["answer"], "yes");
    assert_eq!(review["candidate_commit"], candidate);
    // The Worker's answer was not given to the Reviewer.
    assert_eq!(
        review["clarification"]["answers"].as_array().unwrap().len(),
        1
    );
}

#[test]
fn dirty_unconfigured_and_tampered_states_fail_safely() {
    // A role that dirties the checkout and then asks does not get a pending question.
    let fx = fixture(false, true);
    let (run, _) = fx.start("dirty", &[("FAKE_MODE", "dirty")]);
    let t = trace(&fx, &run);
    assert_eq!(t["state"]["status"], "running"); // uncertain: explicit reset required
    assert!(t["state"]["pending_clarification"].is_null());
    assert!(!run.join("actions/action-1").exists());
    // A role that did not opt in cannot ask.
    let fx2 = fixture(false, false);
    let (run2, _) = fx2.start("closed", &[]);
    let t = trace(&fx2, &run2);
    assert_eq!(t["state"]["status"], "running");
    assert!(t["state"]["pending_clarification"].is_null());
    assert!(packet(&run2, 0).get("clarification").is_none());
    // Changing the checkout while a question is open blocks the answer.
    let (run3, o) = fx.start("tamper", &[]);
    ok(&o);
    let id = pending(&fx, &run3)["request_id"]
        .as_str()
        .unwrap()
        .to_owned();
    fs::write(run3.join("worktree/stray.txt"), "x").unwrap();
    let denied = answer(&fx, &run3, &id, "staging");
    assert!(!denied.status.success());
    let message = String::from_utf8_lossy(&denied.stderr).to_string();
    assert!(
        message.contains("reset is not available") && message.contains("manually"),
        "{message}"
    );
    assert_eq!(
        status(&fx, &run3)["state"]["status"],
        "awaiting_clarification"
    );
}

#[test]
fn repeated_questions_stop_at_a_bound() {
    let fx = fixture(false, true);
    let env = [("FAKE_MODE", "always")];
    let (run, o) = fx.start("run", &env);
    ok(&o);
    for round in 0..3 {
        let id = pending(&fx, &run)["request_id"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(pending(&fx, &run)["question"], format!("question {round}"));
        ok(&answer(&fx, &run, &id, "a"));
        let _ = fx.cli(&["resume", run.to_str().unwrap()], &env, None);
    }
    let s = status(&fx, &run);
    assert_eq!(s["state"]["status"], "stopped");
    assert!(s["state"]["stop_reason"]
        .as_str()
        .unwrap()
        .contains("clarification limit"));
}

#[test]
fn bundled_example_validates() {
    let fx = fixture(false, true);
    let o = fx.cli(
        &["validate", "examples/clarification/workflow.toml"],
        &[],
        None,
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
}

#[test]
fn same_named_runs_in_different_projects_get_distinct_ids_and_reject_each_other() {
    let (a, b) = (fixture(false, true), fixture(false, true));
    let mk = |fx: &Fx| {
        let dir = fx.root.join("one").join("demo");
        fs::create_dir(fx.root.join("one")).unwrap();
        let context = fx.root.join("task.txt");
        fs::write(&context, "q\n").unwrap();
        ok(&fx.cli(
            &[
                "run",
                fx.repo.join("workflow.toml").to_str().unwrap(),
                "--project",
                fx.repo.to_str().unwrap(),
                "--run-dir",
                dir.to_str().unwrap(),
                "--context",
                context.to_str().unwrap(),
            ],
            &[],
            None,
        ));
        dir
    };
    let (ra, rb) = (mk(&a), mk(&b));
    let ia = pending(&a, &ra)["request_id"].as_str().unwrap().to_owned();
    let ib = pending(&b, &rb)["request_id"].as_str().unwrap().to_owned();
    assert_eq!(status(&a, &ra)["run_id"], status(&b, &rb)["run_id"]);
    assert_ne!(ia, ib);
    assert!(!answer(&a, &ra, &ib, "x").status.success());
    assert!(!answer(&b, &rb, &ia, "x").status.success());
    assert_eq!(status(&a, &ra)["state"]["status"], "awaiting_clarification");
    ok(&answer(&a, &ra, &ia, "x"));
}
