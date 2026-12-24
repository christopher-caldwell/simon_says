//! Questions, session continuation and fallback, discussion and revision, with scripted
//! Codex and Claude CLIs.
#![cfg(target_os = "macos")]
use serde_json::Value;
use std::{
    fs,
    io::{BufRead, BufReader, Read},
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::{Command, Output, Stdio},
    time::{Duration, Instant},
};

/// One script stands in for `codex`, `claude` and the command roles. It reports unknown
/// sessions exactly as codex-cli 0.172.0 and Claude Code 2.1.355 do.
const AGENT: &str = r##"#!/usr/bin/env python3
import json, os, pathlib, sys, time, uuid
control = pathlib.Path(os.environ["CONTROL"])
p = json.loads(pathlib.Path(os.environ["SIMON_PACKET"]).read_text())
cli = os.path.basename(sys.argv[0])
prompt = sys.stdin.read() if cli in ("codex", "claude") else ""
me, stage = p["run_id"].split(".")[0], p["stage"]
own = str(uuid.uuid5(uuid.NAMESPACE_URL, me))
flag = "--resume" if cli == "claude" else "resume"
resumed = sys.argv[sys.argv.index(flag) + 1] if flag in sys.argv else None

def emit(text):
    global resumed
    if resumed and (control / f"switch-{me}").exists():
        resumed = str(uuid.uuid4())
    if cli == "codex":
        print(json.dumps({"type": "thread.started", "thread_id": resumed or own}))
        print(json.dumps({"type": "item.completed", "item": {"type": "agent_message", "text": text}}))
        print(json.dumps({"type": "turn.completed"}))
    elif cli == "claude":
        print(json.dumps({"type": "system", "subtype": "init", "session_id": resumed or own}))
        print(json.dumps({"type": "result", "subtype": "success", "is_error": False,
                          "result": text, "session_id": resumed or own}))
    else:
        print(text)
    sys.exit(0)

def reply(report="", outcome="complete", **extra):
    emit(json.dumps({"action_id": p["action_id"], "outcome": outcome, "report": report,
                     "candidate_commit": None, "inspected_commit": None, **extra}))

if stage == "prep":
    reply("PREP-TEXT")
if stage == "reconcile":
    (control / "reconcile.json").write_text(json.dumps(p["last_transition"]))
    reply("reconciled")
kind = "discussion" if "discussion" in p else "action"
with (control / "calls.log").open("a") as f:
    f.write(f"{me} {kind} {resumed or '-'}\n")
(control / f"packet-{me}.json").write_text(json.dumps(p))
(control / f"prompt-{me}.txt").write_text(prompt)
if resumed and (control / f"lost-{me}").exists():
    (control / f"lost-{me}").unlink()
    if cli == "codex":
        sys.stderr.write(f"Error: thread/resume: thread/resume failed: no rollout found for thread id {resumed} (code -32600)\n")
    else:
        print(json.dumps({"type": "result", "subtype": "error_during_execution", "is_error": True,
                          "num_turns": 0, "startup_failure_reason": "resume_target_not_found"}))
    sys.exit(1)
if resumed and (control / f"broken-{me}").exists():
    sys.stderr.write("Error: connection reset\n")
    sys.exit(1)
assert resumed in (None, own), "resumed someone else's session"
if kind == "discussion":
    assert not prompt or prompt.rstrip().endswith("Operator: " + p["discussion"]["message"])
    if (control / "edit-in-discussion").exists():
        pathlib.Path("stray.txt").write_text("x")
    emit("about that: " + p["discussion"]["message"])
while (control / f"hold-{me}").exists():
    time.sleep(0.05)
answers = p.get("clarification", {}).get("answers", [])
reject = control / f"reject-{me}"
if reject.exists():
    reject.unlink()
    reply("rejected", "undeclared")
want = control / f"ask-{me}"
if want.exists() and len(answers) < int(want.read_text()):
    with open("draft.txt", "a") as f:
        f.write(f"draft {len(answers)}\n")
    reply(f"notes {len(answers)} from {me}", "clarify", question=f"q{len(answers)} from {me}")
if p.get("gate") == "reviewer":
    reply("approved", "pass", inspected_commit=p["candidate_commit"])
if "revision" in p:
    reply(f"{me} revised: {p['revision']['request']}")
reply(f"{me} report after {len(answers)} answers")
"##;

const PARTICIPANTS: &str = r#"schema_version = 1
name = "conversation"
start = "prep"
[roles.prep]
kind = "command"
argv = ["python3", "-B", "agent.py"]
[roles.scout]
kind = "agent"
adapter = "codex"
profile = "role.md"
timeout_seconds = 15
[roles.reader]
kind = "agent"
adapter = "claude"
profile = "role.md"
timeout_seconds = 15
[stages.prep]
worker = "prep"
instructions = "instructions.md"
on_pass = "investigate"
[stages.investigate]
instructions = "instructions.md"
on_pass = "reconcile"
max_attempts = 1
[stages.investigate.participants]
a = "scout"
b = "reader"
c = "scout"
d = "reader"
[stages.reconcile]
worker = "prep"
instructions = "instructions.md"
on_pass = "complete"
"#;

struct Env {
    _t: tempfile::TempDir,
    project: PathBuf,
    control: PathBuf,
    run: PathBuf,
    path: String,
}
impl Env {
    fn new(workflow: &str) -> Self {
        Self::with_instructions(workflow, "Investigate.\n", "Look into it.\n")
    }
    fn with_instructions(workflow: &str, profile: &str, instructions: &str) -> Self {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().canonicalize().unwrap();
        let (project, control, bin) = (root.join("p"), root.join("control"), root.join("bin"));
        for dir in [&project, &control, &bin] {
            fs::create_dir(dir).unwrap();
        }
        for name in ["codex", "claude"] {
            fs::write(bin.join(name), AGENT).unwrap();
            fs::set_permissions(bin.join(name), fs::Permissions::from_mode(0o755)).unwrap();
        }
        fs::write(project.join("agent.py"), AGENT).unwrap();
        fs::write(project.join("role.md"), profile).unwrap();
        fs::write(project.join("instructions.md"), instructions).unwrap();
        fs::write(project.join("workflow.toml"), workflow).unwrap();
        for args in [
            &["init", "-q"][..],
            &["config", "user.name", "T"],
            &["config", "user.email", "t@example.invalid"],
            &["add", "."],
            &["commit", "-qm", "base"],
        ] {
            assert!(Command::new("git")
                .arg("-C")
                .arg(&project)
                .args(args)
                .status()
                .unwrap()
                .success());
        }
        Env {
            path: format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
            run: root.join("run"),
            _t: t,
            project,
            control,
        }
    }
    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_simon-says"));
        c.args(args)
            .env("PATH", &self.path)
            .env("CONTROL", &self.control);
        c
    }
    fn cli(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }
    fn ok(&self, args: &[&str]) -> String {
        let out = self.cli(args);
        assert!(out.status.success(), "{args:?}: {}", text(&out));
        text(&out)
    }
    fn run_args(&self, conversation: &str) -> Vec<String> {
        let s = |p: PathBuf| p.to_str().unwrap().to_owned();
        let mut args = vec![
            "run".into(),
            s(self.project.join("workflow.toml")),
            "--project".into(),
            s(self.project.clone()),
            "--run-dir".into(),
            s(self.run.clone()),
        ];
        if !conversation.is_empty() {
            args.extend(["--conversation".into(), conversation.into()]);
        }
        args
    }
    fn start(&self, conversation: &str) -> Output {
        let args = self.run_args(conversation);
        self.cli(&args.iter().map(String::as_str).collect::<Vec<_>>())
    }
    fn run_dir(&self) -> &str {
        self.run.to_str().unwrap()
    }
    fn set(&self, name: &str, value: &str) {
        fs::write(self.control.join(name), value).unwrap();
    }
    fn read(&self, path: PathBuf) -> Value {
        serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
    }
    fn state(&self) -> Value {
        self.read(self.run.join("state.json"))["state"].clone()
    }
    fn lane(&self, id: &str) -> Value {
        self.read(
            self.run
                .join("participants/investigate-v1")
                .join(id)
                .join("state.json"),
        )["state"]
            .clone()
    }
    fn request(&self, id: &str) -> String {
        self.lane(id)["pending_clarification"]["request_id"]
            .as_str()
            .unwrap()
            .to_owned()
    }
    fn answer(&self, id: &str, answer: &str) -> String {
        let request = self.request(id);
        self.ok(&[
            "answer",
            self.run_dir(),
            "--request",
            &request,
            "--text",
            answer,
        ])
    }
    /// Calls made by one participant: (kind, resumed session or "-").
    fn calls(&self, id: &str) -> Vec<(String, String)> {
        fs::read_to_string(self.control.join("calls.log"))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| {
                let mut f = l.split(' ');
                (f.next() == Some(id)).then(|| (f.next().unwrap().into(), f.next().unwrap().into()))
            })
            .collect()
    }
    fn submissions(&self) -> Vec<Value> {
        self.read(self.control.join("reconcile.json"))["submissions"]
            .as_array()
            .unwrap()
            .clone()
    }
}
fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}
fn wait_for(mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(60), "timed out");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// `a` runs under scripted Codex and `b` under scripted Claude.
#[test]
fn waiting_costs_nothing_and_each_provider_continues_its_own_session() {
    let e = Env::new(PARTICIPANTS);
    e.set("ask-a", "4");
    e.set("ask-b", "4");
    let out = e.start("on");
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(e.state()["status"], "awaiting_participants");
    assert_eq!(e.lane("c")["status"], "complete");
    // Longer than the roles' action timeout, with no controller running.
    std::thread::sleep(Duration::from_secs(16));
    for round in 0..4 {
        e.answer("a", &format!("answer {round}"));
        e.answer("b", &format!("answer {round}"));
        e.ok(&["resume", e.run_dir()]);
    }
    assert_eq!(e.state()["status"], "complete", "{}", e.state());
    for id in ["a", "b"] {
        let calls = e.calls(id);
        assert_eq!(calls.len(), 5, "{id}: {calls:?}");
        assert_eq!(calls[0].1, "-");
        assert!(calls[1..].iter().all(|c| c.1 == calls[1].1 && c.1 != "-"));
        // Four follow-ups passed the old cap and spent none of the single attempt.
        assert_eq!(e.lane(id)["stage_attempts"], 1);
        let kept = e
            .run
            .join("participants/investigate-v1")
            .join(id)
            .join("worktree/draft.txt");
        assert_eq!(fs::read_to_string(kept).unwrap().lines().count(), 4);
    }
    assert_ne!(e.calls("a")[1].1, e.calls("b")[1].1);
    assert_eq!(e.calls("c").len(), 1);
    assert!(e.submissions()[0]["report"] == "a report after 4 answers");
    assert!(e.submissions()[0].get("session_fallback").is_none());
    assert_eq!(e.submissions()[0]["revision"], 1);
}

#[test]
fn an_unknown_session_falls_back_to_a_disclosed_fresh_one() {
    let e = Env::new(PARTICIPANTS);
    for id in ["a", "b"] {
        e.set(&format!("ask-{id}"), "1");
        e.set(&format!("lost-{id}"), "");
    }
    assert!(e.start("on").status.success());
    e.answer("a", "x");
    e.answer("b", "y");
    e.ok(&["resume", e.run_dir()]);
    assert_eq!(e.state()["status"], "complete", "{}", e.state());
    for (id, index) in [("a", 0), ("b", 1)] {
        let calls = e.calls(id);
        assert_eq!(calls.len(), 3, "{calls:?}");
        assert!(calls[1].1 != "-" && calls[2].1 == "-");
        let disclosed = &e.submissions()[index]["session_fallback"];
        assert!(
            disclosed.as_str().unwrap().contains("no longer exists"),
            "{disclosed}"
        );
        let packet = e.read(e.control.join(format!("packet-{id}.json")));
        assert_eq!(
            packet["clarification"]["answers"][0]["question"],
            format!("q0 from {id}")
        );
        assert!(packet["session_fallback"].is_string());
        assert_eq!(e.lane(id)["stage_attempts"], 1);
    }
}

#[test]
fn any_other_resume_failure_is_uncertain_and_not_replayed() {
    for id in ["a", "b"] {
        let e = Env::new(&PARTICIPANTS.replace("max_attempts = 1", "max_attempts = 3"));
        e.set(&format!("ask-{id}"), "1");
        e.set(&format!("broken-{id}"), "");
        assert!(e.start("on").status.success());
        e.answer(id, "x");
        assert!(!e.cli(&["resume", e.run_dir()]).status.success());
        let reason = e.state()["stop_reason"].to_string();
        assert!(
            reason.contains("action was interrupted") || reason.contains("failed"),
            "{reason}"
        );
        assert_eq!(e.calls(id).len(), 2);
        assert_ne!(e.lane(id)["status"], "complete");
    }
}

#[test]
fn a_resume_reporting_another_session_is_not_accepted() {
    // `a` is Codex, `b` is Claude; first in discussion, then in a continued action.
    for id in ["a", "b"] {
        let e = Env::new(&PARTICIPANTS.replace("max_attempts = 1", "max_attempts = 3"));
        e.set("ask-c", "1");
        assert!(e.start("on").status.success());
        let before = e.lane(id);
        e.set(&format!("switch-{id}"), "");
        let out = e.cli(&[
            "discuss",
            e.run_dir(),
            "--participant",
            id,
            "--text",
            "why?",
        ]);
        assert!(!out.status.success());
        assert!(text(&out).contains("different session"), "{}", text(&out));
        assert!(!text(&out).contains("about that"), "{}", text(&out));
        assert_eq!(e.lane(id), before);
        assert!(!e
            .run
            .join("participants/investigate-v1")
            .join(id)
            .join("discussions/1/reply.json")
            .exists());
        assert_eq!(e.calls(id).len(), 2);

        let e = Env::new(&PARTICIPANTS.replace("max_attempts = 1", "max_attempts = 3"));
        e.set(&format!("ask-{id}"), "1");
        assert!(e.start("on").status.success());
        let sessions = e.lane(id)["sessions"].clone();
        e.set(&format!("switch-{id}"), "");
        e.answer(id, "x");
        assert!(!e.cli(&["resume", e.run_dir()]).status.success());
        assert!(!e.cli(&["resume", e.run_dir()]).status.success());
        assert_eq!(e.lane(id)["sessions"], sessions);
        assert_ne!(e.lane(id)["status"], "complete");
        assert_eq!(e.calls(id).len(), 2);
    }
}

#[test]
fn a_continuation_interrupted_by_a_lost_controller_is_not_replayed() {
    let e = Env::new(&PARTICIPANTS.replace("max_attempts = 1", "max_attempts = 3"));
    e.set("ask-a", "1");
    assert!(e.start("on").status.success());
    e.answer("a", "x");
    e.set("hold-a", "");
    let mut controller = e
        .command(&["resume", e.run_dir()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    wait_for(|| e.calls("a").len() == 2);
    controller.kill().unwrap();
    controller.wait().unwrap();
    // The orphaned scripted provider exits once released; its result is never applied.
    fs::remove_file(e.control.join("hold-a")).unwrap();
    assert!(!e.cli(&["resume", e.run_dir()]).status.success());
    assert!(e.state()["stop_reason"]
        .to_string()
        .contains("action was interrupted"));
    assert_eq!(e.calls("a").len(), 2);
}

#[test]
fn an_answer_or_revision_restarts_only_its_target_while_others_work() {
    let e = Env::new(PARTICIPANTS);
    e.set("ask-c", "1");
    e.set("hold-d", "");
    let args = e.run_args("on");
    let mut controller = e
        .command(&args.iter().map(String::as_str).collect::<Vec<_>>())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let status = |id: &str| {
        let state = e
            .run
            .join("participants/investigate-v1")
            .join(id)
            .join("state.json");
        state.exists().then(|| e.lane(id)["status"].clone())
    };
    wait_for(|| status("c").is_some_and(|s| s == "awaiting_clarification"));
    wait_for(|| status("a").is_some_and(|s| s == "complete"));
    wait_for(|| e.calls("d").len() == 1);
    let next = e.answer("c", "go");
    assert!(next.contains("still running"), "{next}");
    // D stays held until C has finished its continuation.
    wait_for(|| status("c").is_some_and(|s| s == "complete"));
    // The run lock can outlive the visible status briefly.
    wait_for(|| {
        let args = [
            "revise",
            e.run_dir(),
            "--participant",
            "a",
            "--text",
            "more",
        ];
        let out = e.cli(&args);
        out.status.success() && text(&out).contains("still running")
    });
    wait_for(|| e.calls("a").len() == 2 && status("a").is_some_and(|s| s == "complete"));
    assert_eq!(status("d").unwrap(), "running");
    assert!(controller.try_wait().unwrap().is_none());
    fs::remove_file(e.control.join("hold-d")).unwrap();
    assert!(controller.wait().unwrap().success());
    assert_eq!(e.state()["status"], "complete", "{}", e.state());
    assert_eq!(e.submissions()[0]["report"], "a revised: more");
    assert_eq!(e.submissions()[2]["report"], "c report after 1 answers");
    assert_eq!(
        ["a", "b", "c", "d"].map(|id| e.calls(id).len()),
        [2, 1, 2, 1]
    );
    assert_eq!(e.lane("a")["stage_attempts"], 1);
    assert_eq!(e.lane("c")["stage_attempts"], 1);
}

#[test]
fn discussion_changes_nothing_and_revision_reopens_only_its_target() {
    for target in ["a", "d"] {
        let e = Env::new(PARTICIPANTS);
        e.set("ask-c", "1");
        assert!(e.start("on").status.success());
        let before = e.lane(target);
        let reply = e.ok(&[
            "discuss",
            e.run_dir(),
            "--participant",
            target,
            "--text",
            "why?",
        ]);
        assert!(reply.contains("about that: why?"), "{reply}");
        let after = e.lane(target);
        for field in [
            "status",
            "accepted_commit",
            "last_transition",
            "stage_attempts",
        ] {
            assert_eq!(before[field], after[field], "{field}");
        }
        assert_eq!(e.calls(target)[1].0, "discussion");
        assert_ne!(e.calls(target)[1].1, "-");

        e.ok(&[
            "revise",
            e.run_dir(),
            "--participant",
            target,
            "--text",
            "check again",
        ]);
        e.ok(&["resume", e.run_dir()]);
        // The waiting participant is untouched; only the target ran again.
        assert_eq!(e.state()["status"], "awaiting_participants");
        assert_eq!(e.calls("c").len(), 1);
        assert_eq!(e.calls(target).len(), 3);
        assert_ne!(e.calls(target)[2].1, "-");
        let packet = e.read(e.control.join(format!("packet-{target}.json")));
        assert_eq!(packet["discussions"][0]["message"], "why?");
        assert_eq!(packet["last_transition"]["report"], "PREP-TEXT");
        let lane = e.lane(target);
        assert_eq!(
            lane["prior_submissions"][0]["report"],
            format!("{target} report after 0 answers")
        );
        assert_eq!(lane["prior_submissions"][0]["revision"], 1);
        assert_eq!(lane["stage_attempts"], 1);
        let trace = e.ok(&["trace", e.run_dir()]);
        assert!(trace.contains("status=complete revision=2"), "{trace}");

        e.answer("c", "done");
        e.ok(&["resume", e.run_dir()]);
        let subs = e.submissions();
        assert_eq!(subs.len(), 4);
        let revised = subs.iter().find(|s| s["participant"] == target).unwrap();
        assert_eq!(revised["report"], format!("{target} revised: check again"));
        assert_eq!(revised["revision"], 2);
        assert_eq!(["b"].map(|id| e.calls(id).len()), [1]);
        // Nothing can be reopened after the stage advanced.
        let late = e.cli(&[
            "revise",
            e.run_dir(),
            "--participant",
            target,
            "--text",
            "again",
        ]);
        assert!(!late.status.success());
    }
}

/// A reports unknowns, B proposes a fix, C asks three times and waits, D revises.
fn four_participant_ticket(mode: &str) {
    let workflow = match mode {
        "" => PARTICIPANTS.to_owned(),
        _ => PARTICIPANTS.replace(
            "max_attempts = 1",
            &format!("max_attempts = 1\napproval = \"{mode}\""),
        ),
    };
    let e = Env::new(&workflow);
    e.set("ask-c", "3");
    // Hold B so that A's report is read, and approved, while the controller is running.
    e.set("hold-b", "");
    let args = e.run_args("on");
    let mut controller = e
        .command(&args.iter().map(String::as_str).collect::<Vec<_>>())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let view = || -> Value {
        let out = e.cli(&["submissions", e.run_dir()]);
        serde_json::from_slice(&out.stdout).unwrap_or(Value::Null)
    };
    let entry = |id: &str| -> Value {
        view()["submissions"]
            .as_array()
            .and_then(|l| l.iter().find(|s| s["participant"] == id).cloned())
            .unwrap_or(Value::Null)
    };
    let approve = |id: &str, approval: &str| {
        let mut args = vec![
            "approve-submissions",
            e.run_dir(),
            "--expected-approval",
            approval,
        ];
        if !id.is_empty() {
            args.extend(["--participant", id]);
        }
        e.cli(&args)
    };
    let ok = |out: Output| assert!(out.status.success(), "{}", text(&out));
    let refused = |out: Output| assert!(!out.status.success(), "{}", text(&out));
    let id_of = |id: &str| entry(id)["approval_id"].as_str().unwrap().to_owned();
    let group_id = || view()["group"]["approval_id"].as_str().unwrap().to_owned();
    wait_for(|| !entry("a").is_null());
    assert_eq!(entry("a")["report"], "a report after 0 answers");
    if mode == "individual" {
        ok(approve("a", &id_of("a")));
    }
    fs::remove_file(e.control.join("hold-b")).unwrap();
    assert!(controller.wait().unwrap().success());

    for answer in ["help me draft a question for Product", "asked Product"] {
        e.answer("c", answer);
        e.ok(&["resume", e.run_dir()]);
    }
    assert_eq!(e.lane("c")["status"], "awaiting_clarification");
    let first_d = entry("d");
    let mut old_d = String::new();
    match mode {
        "individual" => {
            ok(approve("b", &id_of("b")));
            old_d = id_of("d");
            ok(approve("d", &old_d));
            refused(approve("c", "sub-none"));
            refused(approve("", &old_d));
        }
        "group" => {
            assert!(view()["group"].is_null());
            refused(approve("", "sub-none"));
            refused(approve("a", "sub-none"));
        }
        _ => refused(approve("a", "sub-none")),
    }
    // Longer than the action timeout, with no controller running.
    std::thread::sleep(Duration::from_secs(16));
    let untouched: Vec<Value> = ["a", "b", "c"].map(|id| e.lane(id)).into();
    e.ok(&[
        "revise",
        e.run_dir(),
        "--participant",
        "d",
        "--text",
        "what about the retry path?",
    ]);
    e.ok(&["resume", e.run_dir()]);
    assert_eq!(untouched, ["a", "b", "c"].map(|id| e.lane(id)));
    assert_eq!(entry("d")["revision"], 2);
    assert_eq!(entry("d")["commit"], first_d["commit"]);
    assert_eq!(
        e.lane("d")["prior_submissions"][0]["report"],
        first_d["report"]
    );
    if mode == "individual" {
        assert_eq!(entry("a")["approved"], true);
        assert_eq!(entry("b")["approved"], true);
        assert_eq!(entry("d")["approved"], false);
        refused(approve("d", &old_d));
    }

    e.answer("c", "Product says yes");
    e.ok(&["resume", e.run_dir()]);
    assert_eq!(
        ["a", "b", "c", "d"].map(|id| e.calls(id).len()),
        [1, 1, 4, 2]
    );
    assert!(e
        .run
        .join("participants/investigate-v1/c/worktree/draft.txt")
        .exists());
    let held = |e: &Env| {
        e.ok(&["resume", e.run_dir()]);
        assert_eq!(
            e.state()["status"],
            "awaiting_participants",
            "{}",
            e.state()
        );
        assert!(!e.control.join("reconcile.json").exists());
    };
    match mode {
        "individual" => {
            held(&e);
            ok(approve("c", &id_of("c")));
            held(&e);
            refused(approve("d", &old_d));
            ok(approve("d", &id_of("d")));
            e.ok(&["resume", e.run_dir()]);
        }
        "group" => {
            held(&e);
            let stale = group_id();
            ok(approve("", &stale));
            // Approved but not yet resumed: a replacement still voids it.
            e.ok(&[
                "revise",
                e.run_dir(),
                "--participant",
                "a",
                "--text",
                "name the unknowns",
            ]);
            held(&e);
            assert_eq!(view()["group"]["approved"], false);
            refused(approve("", &stale));
            ok(approve("", &group_id()));
            e.ok(&["resume", e.run_dir()]);
        }
        _ => {}
    }
    assert_eq!(e.state()["status"], "complete", "{}", e.state());
    let subs = e.submissions();
    assert_eq!(subs.len(), 4);
    assert_eq!(subs[2]["report"], "c report after 3 answers");
    assert_eq!(subs[3]["report"], "d revised: what about the retry path?");
    assert_eq!(subs[3]["revision"], 2);
    // The group path keeps its stale approval as evidence.
    let expected = match mode {
        "group" => 2,
        "individual" => 4,
        _ => 0,
    };
    assert_eq!(e.state()["approvals"].as_array().unwrap().len(), expected);
    refused(e.cli(&["submissions", e.run_dir()]));
}

#[test]
fn ticket_advances_automatically_by_default() {
    four_participant_ticket("");
}
#[test]
fn ticket_waits_for_a_group_approval_of_current_submissions() {
    four_participant_ticket("group");
}
#[test]
fn ticket_waits_for_each_current_individual_approval() {
    four_participant_ticket("individual");
}

#[test]
fn approval_is_declared_only_on_participant_stages() {
    for workflow in [
        PARTICIPANTS.replace("max_attempts = 1", "approval = \"both\""),
        PARTICIPANTS.replace(
            "on_pass = \"complete\"",
            "on_pass = \"complete\"\napproval = \"group\"",
        ),
    ] {
        let e = Env::new(&workflow);
        assert!(!e.start("").status.success());
        assert!(!e.run.exists());
    }
}

#[test]
fn a_discussion_that_edits_files_is_refused() {
    let e = Env::new(PARTICIPANTS);
    e.set("ask-c", "1");
    assert!(e.start("on").status.success());
    e.set("edit-in-discussion", "");
    let out = e.cli(&[
        "discuss",
        e.run_dir(),
        "--participant",
        "a",
        "--text",
        "why?",
    ]);
    assert!(
        text(&out).contains("changed the checkout"),
        "{}",
        text(&out)
    );
    assert_eq!(e.lane("a")["status"], "complete");
}

#[test]
fn the_user_controls_whether_agents_may_ask() {
    // Unset: these roles did not opt in, so a question is refused.
    for setting in ["", "off"] {
        let e = Env::new(PARTICIPANTS);
        e.set("ask-a", "1");
        assert!(!e.start(setting).status.success());
        assert!(e.lane("a")["pending_clarification"].is_null());
        let prompt = fs::read_to_string(e.control.join("prompt-a.txt")).unwrap();
        assert_eq!(prompt.contains("disabled questions"), setting == "off");
        assert!(!prompt.contains("ask the operator"));
    }
}

#[test]
fn discussion_falls_back_and_the_user_can_close_questions_mid_run() {
    let e = Env::new(PARTICIPANTS);
    e.set("ask-c", "2");
    let context = e.control.join("context.txt");
    fs::write(&context, "TASK-CONTEXT").unwrap();
    let mut args = e.run_args("on");
    args.extend(["--context".into(), context.to_str().unwrap().into()]);
    let out = e.cli(&args.iter().map(String::as_str).collect::<Vec<_>>());
    assert!(out.status.success(), "{}", text(&out));
    for id in ["a", "b"] {
        e.ok(&[
            "discuss",
            e.run_dir(),
            "--participant",
            id,
            "--text",
            "first",
        ]);
        e.set(&format!("lost-{id}"), "");
        let reply = e.ok(&[
            "discuss",
            e.run_dir(),
            "--participant",
            id,
            "--text",
            "why?",
        ]);
        assert!(reply.contains("no longer exists"), "{reply}");
        assert_eq!(e.calls(id).len(), 4);
        assert_eq!(e.calls(id)[3].1, "-");
        let packet = e.read(e.control.join(format!("packet-{id}.json")));
        assert_eq!(packet["last_transition"]["report"], "PREP-TEXT");
        assert_eq!(packet["run_context"], "TASK-CONTEXT");
        assert_eq!(packet["original_profile"], "Investigate.\n");
        assert!(packet["clarification"]["answers"]
            .as_array()
            .unwrap()
            .is_empty());
        assert_eq!(
            packet["discussion"]["report"],
            format!("{id} report after 0 answers")
        );
        assert_eq!(packet["discussion"]["earlier"][0]["message"], "first");
    }
    e.ok(&["conversation", e.run_dir(), "off"]);
    // The pending question can still be answered; a further one is refused.
    e.answer("c", "x");
    assert!(!e.cli(&["resume", e.run_dir()]).status.success());
    assert!(e.lane("c")["pending_clarification"].is_null());
    assert_eq!(e.calls("c").len(), 2);
}

#[test]
fn known_failures_preserve_answers_discussion_revisions_and_unfinished_work() {
    let e = Env::new(&PARTICIPANTS.replace("max_attempts = 1", "max_attempts = 2"));
    e.set("ask-a", "1");
    assert!(e.start("on").status.success());
    assert!(discuss(&e, "a", "what options?").status.success());
    e.answer("a", "blue");
    e.ok(&[
        "revise",
        e.run_dir(),
        "--participant",
        "b",
        "--text",
        "check again",
    ]);
    for id in ["a", "b"] {
        e.set(&format!("reject-{id}"), "");
    }
    e.ok(&["resume", e.run_dir()]);
    for id in ["a", "b"] {
        assert_eq!(e.lane(id)["stage_attempts"], 2);
        let packet = e.read(e.control.join(format!("packet-{id}.json")));
        assert_eq!(packet["retry_of"], "action-1");
        assert!(e.lane(id)["retry_of"].is_null());
        assert_eq!(e.calls(id).last().unwrap().1, "-");
        assert!(e.lane(id)["session_fallback"].is_string());
    }
    let a = e.read(e.control.join("packet-a.json"));
    assert_eq!(a["clarification"]["answers"][0]["answer"], "blue");
    assert_eq!(a["discussions"][0]["message"], "what options?");
    assert_eq!(
        fs::read_to_string(
            e.run
                .join("participants/investigate-v1/a/worktree/draft.txt")
        )
        .unwrap(),
        "draft 0
"
    );
    let b = e.read(e.control.join("packet-b.json"));
    assert_eq!(b["revision"]["previous_report"], "b report after 0 answers");
    assert_eq!(b["revision"]["request"], "check again");
    assert!(b.get("discussions").is_none());
    assert_eq!(e.submissions()[1]["revision"], 2);
    assert_eq!(e.calls("c").len(), 1);
    assert_eq!(e.calls("d").len(), 1);
}

#[test]
fn unfinished_work_cannot_replace_the_next_command() {
    let e = Env::new(
        &PARTICIPANTS
            .replace(
                "start = \"prep\"",
                "start = \"prep\"\nfrozen_project_files = [\"agent.py\"]",
            )
            .replace("c = \"scout\"", "c = \"prep\""),
    );
    e.set("ask-c", "1");
    assert!(e.start("on").status.success());
    let dir = e.run.join("participants/investigate-v1/c/worktree");
    fs::write(dir.join("agent.py"), "open('executed','w').close()").unwrap();
    e.answer("c", "blue");
    assert!(!e.cli(&["resume", e.run_dir()]).status.success());
    assert!(e.lane("c")["stop_reason"]
        .to_string()
        .contains("frozen authority file"));
    assert!(!dir.join("executed").exists());
}

#[test]
fn repeated_failure_after_an_answer_stops_at_the_limit() {
    let e = Env::new(&PARTICIPANTS.replace("max_attempts = 1", "max_attempts = 3"));
    e.set("ask-a", "1");
    assert!(e.start("on").status.success());
    // Turning questions off makes the follow-up a protocol violation, a known failure.
    e.set("ask-a", "2");
    e.ok(&["conversation", e.run_dir(), "off"]);
    e.answer("a", "x");
    assert!(!e.cli(&["resume", e.run_dir()]).status.success());
    let reason = e.state()["stop_reason"].to_string();
    assert!(reason.contains("no retry left"), "{reason}");
    assert!(!e.run.join("participants/investigate-v1/a.2").exists());
    assert_eq!(e.lane("a")["stage_attempts"], 3);
    assert_eq!(e.calls("a").len(), 4);
}

const SEQUENCE: &str = r#"schema_version = 1
name = "sessions"
start = "first"
[roles.worker]
kind = "agent"
adapter = "ADAPTER"
profile = "role.md"
session = "SESSION"
[stages.first]
worker = "worker"
instructions = "instructions.md"
on_pass = "second"
[stages.second]
worker = "worker"
instructions = "instructions.md"
on_pass = "complete"
"#;

#[test]
fn an_interview_can_follow_up_on_the_same_topic_and_save_a_file() {
    let instructions =
        "Ask about the same preference twice, even if you can proceed. Save draft.txt.";
    let e = Env::with_instructions(
        r#"schema_version = 1
name = "preferences"
start = "interview"
[roles.host]
kind = "agent"
adapter = "codex"
profile = "role.md"
[stages.interview]
worker = "host"
instructions = "instructions.md"
on_pass = "complete"
max_attempts = 1
"#,
        "Interview the operator about color preferences.",
        instructions,
    );
    e.set("ask-run", "2");
    let out = e.start("on");
    assert!(out.status.success(), "{}", text(&out));
    for answer in ["I like green", "Specifically forest green"] {
        let state = e.state();
        let request = state["pending_clarification"]["request_id"]
            .as_str()
            .unwrap();
        let prompt = fs::read_to_string(e.control.join("prompt-run.txt")).unwrap();
        assert!(prompt.contains(instructions));
        assert!(!prompt.contains("cannot proceed responsibly"));
        assert!(!prompt.contains("Ask only if"));
        assert!(!prompt.contains("select a declared route"));
        e.ok(&[
            "answer",
            e.run_dir(),
            "--request",
            request,
            "--text",
            answer,
        ]);
        e.ok(&["resume", e.run_dir()]);
    }
    let packet = e.read(e.control.join("packet-run.json"));
    assert_eq!(packet["direct_handoff"], true);
    assert!(packet.get("report_only").is_none());
    assert_eq!(
        packet["clarification"]["answers"][1]["answer"],
        "Specifically forest green"
    );
    let state = e.state();
    assert_eq!(state["status"], "complete");
    assert_eq!(state["stage_attempts"], 1);
    let draft = Command::new("git")
        .arg("-C")
        .arg(e.run.join("worktree"))
        .args(["show", "HEAD:draft.txt"])
        .output()
        .unwrap();
    assert!(draft.status.success(), "{}", text(&draft));
    assert_eq!(draft.stdout, b"draft 0\ndraft 1\n");
}

#[test]
fn a_new_assignment_resumes_only_when_the_role_asks_for_it() {
    for adapter in ["codex", "claude"] {
        for (session, resumes) in [("always_fresh", false), ("resume_when_possible", true)] {
            let e = Env::new(
                &SEQUENCE
                    .replace("ADAPTER", adapter)
                    .replace("SESSION", session),
            );
            let out = e.start("");
            assert!(out.status.success(), "{}", text(&out));
            let calls = e.calls("run");
            assert_eq!(calls.len(), 2);
            assert_eq!(calls[1].1 != "-", resumes, "{adapter} {session}");
        }
    }
}

#[test]
fn human_watch_shows_a_new_question_and_its_request_id() {
    let e = Env::new(PARTICIPANTS);
    e.set("ask-c", "1");
    e.set("hold-c", "");
    let args = e.run_args("on");
    let mut controller = e
        .command(&args.iter().map(String::as_str).collect::<Vec<_>>())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    wait_for(|| e.calls("c").len() == 1);
    let mut watch = e
        .command(&["watch", e.run_dir(), "--timeout-seconds", "60"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut out = BufReader::new(watch.stdout.take().unwrap());
    let mut seen = String::new();
    out.read_line(&mut seen).unwrap();
    assert!(!seen.contains("q0 from c"));
    fs::remove_file(e.control.join("hold-c")).unwrap();
    out.read_to_string(&mut seen).unwrap();
    assert!(watch.wait().unwrap().success());
    assert!(controller.wait().unwrap().success());
    let line = format!("(request {}): q0 from c", e.request("c"));
    assert_eq!(seen.matches(&line).count(), 1, "{seen}");
    let next = e.answer("c", "x");
    assert!(next.contains("simon-says resume") && !next.contains("still running"));
}

/// Discuss the open question of `id`, or of an ordinary run when `id` is empty.
fn discuss(e: &Env, id: &str, message: &str) -> Output {
    let mut args = vec!["discuss", e.run_dir(), "--text", message];
    if !id.is_empty() {
        args.extend(["--participant", id]);
    }
    e.cli(&args)
}

#[test]
fn an_open_question_can_be_discussed_at_length_before_it_is_answered() {
    let e = Env::new(PARTICIPANTS);
    e.set("ask-a", "1");
    e.set("ask-b", "1");
    assert!(e.start("on").status.success());
    // Even a path pointing to an asking participant is not a declared ID.
    assert!(!discuss(&e, "./a", "wrong address").status.success());
    for (id, cli) in [("a", "codex"), ("b", "claude")] {
        let dir = e.run.join("participants/investigate-v1").join(id);
        let before = (e.state(), e.lane(id));
        let draft = fs::read_to_string(dir.join("worktree/draft.txt")).unwrap();
        assert_eq!(
            before.1["pending_clarification"]["report"],
            format!("notes 0 from {id}")
        );
        for message in ["what do you mean?", "who would know?"] {
            let out = discuss(&e, id, message);
            assert!(out.status.success(), "{}", text(&out));
            assert!(
                text(&out).contains(&format!("about that: {message}")),
                "{}",
                text(&out)
            );
        }
        assert_eq!((e.state(), e.lane(id)), before, "{cli}");
        assert_eq!(
            fs::read_to_string(dir.join("worktree/draft.txt")).unwrap(),
            draft
        );
        let calls = e.calls(id);
        assert_eq!(calls.len(), 3);
        assert!(calls[1..].iter().all(|c| c.0 == "discussion" && c.1 != "-"));
        let packet = e.read(e.control.join(format!("packet-{id}.json")));
        assert_eq!(
            packet["discussion"]["request_id"],
            before.1["pending_clarification"]["request_id"]
        );
        assert_eq!(packet["discussion"]["question"], format!("q0 from {id}"));
        assert_eq!(packet["discussion"]["report"], format!("notes 0 from {id}"));
        assert_eq!(
            packet["discussion"]["earlier"][0]["message"],
            "what do you mean?"
        );
        assert_eq!(packet["original_action"]["instructions"], "Look into it.\n");
        assert_eq!(
            packet["original_action"]["last_transition"]["report"],
            "PREP-TEXT"
        );
        let shown = e.ok(&["trace", e.run_dir()]);
        assert!(
            shown.contains(&format!("its report: notes 0 from {id}")),
            "{shown}"
        );
    }
    e.answer("a", "now I know");
    e.answer("b", "now I know");
    e.ok(&["resume", e.run_dir()]);
    assert_eq!(e.state()["status"], "complete", "{}", e.state());
    for id in ["a", "b"] {
        let packet = e.read(e.control.join(format!("packet-{id}.json")));
        assert_eq!(packet["discussions"][1]["message"], "who would know?");
        assert_eq!(
            packet["clarification"]["answers"][0]["report"],
            format!("notes 0 from {id}")
        );
        assert!(packet.get("session_fallback").is_none());
    }
}

#[test]
fn an_ordinary_agent_question_can_be_discussed_and_stays_with_its_stage() {
    let e = Env::new(
        &SEQUENCE
            .replace("ADAPTER", "codex")
            .replace("SESSION", "always_fresh"),
    );
    e.set("ask-run", "1");
    e.set("lost-run", "");
    assert!(e.start("on").status.success());
    let before = e.state();
    let out = discuss(&e, "", "why?");
    assert!(out.status.success(), "{}", text(&out));
    assert!(text(&out).contains("no longer exists"), "{}", text(&out));
    let after = e.state();
    for field in [
        "status",
        "pending_clarification",
        "accepted_commit",
        "stage_attempts",
        "unfinished_work",
    ] {
        assert_eq!(before[field], after[field], "{field}");
    }
    // A later turn continues the replacement session.
    assert!(discuss(&e, "", "and then?").status.success());
    assert_ne!(e.calls("run").last().unwrap().1, "-");
    let request = before["pending_clarification"]["request_id"]
        .as_str()
        .unwrap();
    e.ok(&["answer", e.run_dir(), "--request", request, "--text", "x"]);
    // Ask again in the second stage, whose packet must not carry the first stage's talk.
    e.ok(&["resume", e.run_dir()]);
    let trace = e.read(e.run.join("state.json"));
    assert_eq!(trace["state"]["stage"], "second", "{trace}");
    let mut actions: Vec<_> = fs::read_dir(e.run.join("actions"))
        .unwrap()
        .map(|d| d.unwrap().path())
        .collect();
    actions.sort();
    let packets: Vec<Value> = actions
        .iter()
        .map(|d| e.read(d.join("packet.json")))
        .collect();
    assert_eq!(packets[1]["discussions"].as_array().unwrap().len(), 2);
    assert!(packets[1]["session_fallback"].is_string());
    assert!(packets[2].get("discussions").is_none());
}

#[test]
fn a_reviewer_question_can_be_discussed_without_touching_the_candidate() {
    let e = Env::new(
        r#"schema_version = 1
name = "review"
start = "work"
[roles.maker]
kind = "command"
argv = ["python3", "-B", "agent.py"]
[roles.checker]
kind = "agent"
adapter = "claude"
profile = "role.md"
[stages.work]
worker = "maker"
reviewer = "checker"
max_review_cycles = 2
instructions = "instructions.md"
on_pass = "complete"
"#,
    );
    // The command Worker never asks: the reviewer's question is the first.
    let script = AGENT.replace(
        "if want.exists() and",
        "if p[\"gate\"] == \"reviewer\" and want.exists() and",
    );
    fs::write(e.project.join("agent.py"), &script).unwrap();
    fs::write(e.control.parent().unwrap().join("bin/claude"), &script).unwrap();
    assert!(Command::new("git")
        .arg("-C")
        .arg(&e.project)
        .args(["commit", "-qam", "reviewer asks"])
        .status()
        .unwrap()
        .success());
    e.set("ask-run", "1");
    let out = e.start("on");
    assert!(out.status.success(), "{}", text(&out));
    let before = e.state();
    assert_eq!(
        before["pending_clarification"]["gate"], "reviewer",
        "{before}"
    );
    let out = discuss(&e, "", "why?");
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(e.state(), before);
    let request = before["pending_clarification"]["request_id"]
        .as_str()
        .unwrap();
    e.ok(&["answer", e.run_dir(), "--request", request, "--text", "x"]);
    e.ok(&["resume", e.run_dir()]);
    assert_eq!(e.state()["status"], "complete", "{}", e.state());
    let packet = e.read(e.control.join("packet-run.json"));
    assert_eq!(packet["discussions"][0]["message"], "why?");
}

#[test]
fn discussing_an_open_question_may_not_change_unfinished_work() {
    let e = Env::new(PARTICIPANTS);
    e.set("ask-a", "1");
    assert!(e.start("on").status.success());
    let before = e.lane("a");
    e.set("edit-in-discussion", "");
    let out = discuss(&e, "a", "why?");
    assert!(
        text(&out).contains("changed the checkout"),
        "{}",
        text(&out)
    );
    assert!(!text(&out).contains("about that"), "{}", text(&out));
    assert_eq!(e.lane("a"), before);
}

#[test]
fn discussion_never_launches_a_command_role() {
    let workflow = PARTICIPANTS
        .replace("c = \"scout\"", "c = \"prep\"")
        .replace("d = \"reader\"", "d = \"prep\"")
        .replace(
            "argv = [\"python3\", \"-B\", \"agent.py\"]",
            "argv = [\"python3\", \"-B\", \"agent.py\"]\nclarification = true",
        );
    let e = Env::new(&workflow);
    e.set("ask-c", "1");
    let out = e.start("");
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(e.lane("c")["status"], "awaiting_clarification");
    // `c` has an open question and `d` a submitted report; both are command roles.
    for id in ["c", "d"] {
        let out = discuss(&e, id, "why?");
        assert!(!out.status.success());
        assert!(text(&out).contains("native agent"), "{}", text(&out));
        assert_eq!(e.calls(id).len(), 1);
    }
    e.answer("c", "x");
    e.ok(&["resume", e.run_dir()]);
    assert_eq!(e.state()["status"], "complete", "{}", e.state());
}
