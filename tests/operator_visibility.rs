//! Real-subprocess tests for read-only trace/watch and durable cancellation.
//! A wrapper action is steered by files in a control directory instead of sleeps:
//! it announces `started-<action>` and waits for `go-<action>` (or `go-all`).
#![cfg(target_os = "macos")]
use serde_json::Value;
use std::{
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

const WRAPPER: &str = r#"import json, os, sys, time
from pathlib import Path
ctrl = Path(os.environ["CTRL"])
packet_path = Path(os.environ["SIMON_PACKET"])
packet = json.loads(packet_path.read_text())
aid = packet["action_id"]
def flag(name):
    return (ctrl / f"{name}-{aid}").exists()
(ctrl / f"started-{aid}").write_text("1")
if flag("hang"):
    time.sleep(3600)
while not ((ctrl / f"go-{aid}").exists() or (ctrl / "go-all").exists()):
    time.sleep(0.02)
def out(outcome, report, inspected=None):
    print(json.dumps({"action_id": aid, "outcome": outcome, "report": report,
                      "candidate_commit": None, "inspected_commit": inspected}))
if flag("badjson"):
    print("not json"); sys.exit(0)
if flag("block"):
    out("blocked", "Controlled blocker."); sys.exit(0)
if flag("cancelat"):
    # A request becomes durable just before this otherwise valid action exits.
    request = {"schema_version": 1, "run_id": packet["run_id"], "action_id": aid,
               "snapshot_digest": packet["template_digest"], "requested_at_unix": 1, "requester_pid": 0}
    (packet_path.parent / "cancel-request.json").write_text(json.dumps(request))
if flag("reject"):
    import subprocess
    head = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
    out("changes_required", "Controlled change request.", head); sys.exit(0)
if flag("revise"):
    # A correction attempt: add a real change on top of the previous candidate.
    import subprocess
    Path("revision.txt").write_text(aid)
    subprocess.run(["git", "add", "--", "revision.txt"], check=True)
    subprocess.run(["git", "-c", "user.name=Fixture", "-c", "user.email=f@example.invalid", "commit", "-qm", "revise"], check=True)
    head = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
    print(json.dumps({"action_id": aid, "outcome": "complete", "report": "Revised.", "candidate_commit": head, "inspected_commit": None}))
    sys.exit(0)
os.execvp("python3", ["python3", "real_action.py"])
"#;

fn git(repo: &Path, args: &[&str]) {
    let o = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
}
fn wait_for(what: &str, mut ready: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(60);
    while !ready() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(20));
    }
}

struct Fixture {
    _tmp: tempfile::TempDir,
    project: PathBuf,
    run: PathBuf,
    ctrl: PathBuf,
}
impl Fixture {
    fn new(approval: bool) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("project");
        let ctrl = tmp.path().join("ctrl");
        fs::create_dir(&project).unwrap();
        fs::create_dir(&ctrl).unwrap();
        for entry in fs::read_dir("examples/data-report").unwrap() {
            let e = entry.unwrap();
            if e.path().is_file() {
                fs::copy(e.path(), project.join(e.file_name())).unwrap();
            }
        }
        fs::rename(
            project.join("workflow_action.py"),
            project.join("real_action.py"),
        )
        .unwrap();
        fs::write(project.join("workflow_action.py"), WRAPPER).unwrap();
        if approval {
            let path = project.join("workflow.toml");
            let text = fs::read_to_string(&path).unwrap().replacen(
                "max_review_cycles = 3",
                "max_review_cycles = 3\napproval_required = true",
                1,
            );
            fs::write(path, text).unwrap();
        }
        git(&project, &["init", "-q"]);
        git(&project, &["config", "user.name", "Fixture"]);
        git(
            &project,
            &["config", "user.email", "fixture@example.invalid"],
        );
        git(&project, &["add", "."]);
        git(&project, &["commit", "-qm", "baseline"]);
        let run = tmp.path().join("run");
        Self {
            _tmp: tmp,
            project,
            run,
            ctrl,
        }
    }
    fn flag(&self, name: &str, action: u32) {
        fs::write(self.ctrl.join(format!("{name}-action-{action}")), "1").unwrap();
    }
    fn go_all(&self) {
        fs::write(self.ctrl.join("go-all"), "1").unwrap();
    }
    fn cmd(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_simon-says"));
        c.args(args).env("CTRL", &self.ctrl);
        c
    }
    fn cli(&self, args: &[&str]) -> Output {
        self.cmd(args).output().unwrap()
    }
    fn spawn_run(&self) -> Child {
        self.cmd(&[
            "run",
            self.project.join("workflow.toml").to_str().unwrap(),
            "--project",
            self.project.to_str().unwrap(),
            "--run-dir",
            self.run.to_str().unwrap(),
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
    }
    fn resume(&self) -> Child {
        self.cmd(&["resume", self.run.to_str().unwrap()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    }
    fn started(&self, action: u32) {
        let p = self.ctrl.join(format!("started-action-{action}"));
        wait_for("action to start", || p.exists());
    }
    fn trace(&self) -> Value {
        let o = self.cli(&["trace", self.run.to_str().unwrap(), "--json"]);
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        serde_json::from_slice(&o.stdout).unwrap()
    }
    fn state(&self) -> Value {
        serde_json::from_slice(&fs::read(self.run.join("state.json")).unwrap()).unwrap()
    }
    fn action<'a>(view: &'a Value, id: &str) -> &'a Value {
        view["actions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["action_id"] == id)
            .unwrap()
    }
}
fn kill_group(run: &Path, action: u32) {
    let receipt = run.join(format!("actions/action-{action}/process.json"));
    if let Ok(bytes) = fs::read(receipt) {
        let v: Value = serde_json::from_slice(&bytes).unwrap();
        unsafe {
            libc::kill(
                -(v["process_group"].as_i64().unwrap() as i32),
                libc::SIGKILL,
            )
        };
    }
}
fn group_gone(pgid: i64) -> bool {
    unsafe {
        libc::kill(-(pgid as i32), 0) != 0
            && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
    }
}
fn finish(mut child: Child) -> std::process::ExitStatus {
    wait_for("controller to exit", || child.try_wait().unwrap().is_some());
    child.wait().unwrap()
}

#[test]
fn watch_follows_worker_review_correction_pass_without_mutating_and_viewer_exit_is_harmless() {
    let f = Fixture::new(false);
    f.flag("reject", 1); // first review asks for changes
    f.flag("revise", 2);
    let mut controller = f.spawn_run();
    f.started(0);

    // A one-shot read-only view changes nothing while the controller holds the lock.
    let before = (
        fs::read(f.run.join("state.json")).unwrap(),
        fs::read_dir(&f.run).unwrap().count(),
    );
    let view = f.trace();
    assert_eq!(view["state"]["status"], "running");
    assert_eq!(
        Fixture::action(&view, "action-0")["disposition"],
        "in_flight"
    );
    assert!(view["liveness"]
        .as_str()
        .unwrap()
        .starts_with("not inferred"));
    assert_eq!(
        before,
        (
            fs::read(f.run.join("state.json")).unwrap(),
            fs::read_dir(&f.run).unwrap().count()
        )
    );

    // First viewer exits mid-run; the workflow must be unaffected.
    let mut viewer = f
        .cmd(&[
            "watch",
            f.run.to_str().unwrap(),
            "--json",
            "--timeout-seconds",
            "60",
        ])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut first = String::new();
    BufReader::new(viewer.stdout.take().unwrap())
        .read_line(&mut first)
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&first).unwrap()["state"]["action_id"],
        "action-0"
    );
    viewer.kill().unwrap();
    viewer.wait().unwrap();
    assert!(
        controller.try_wait().unwrap().is_none(),
        "viewer exit must not stop the run"
    );

    // A second viewer sees each action while it is in flight, step by step.
    let mut viewer = f
        .cmd(&[
            "watch",
            f.run.to_str().unwrap(),
            "--json",
            "--timeout-seconds",
            "120",
        ])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let (tx, rx) = mpsc::channel();
    let stdout = viewer.stdout.take().unwrap();
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let _ = tx.send(serde_json::from_str::<Value>(&line).unwrap());
        }
    });
    let mut seen = vec![];
    for n in 0..6u32 {
        f.started(n);
        let id = format!("action-{n}");
        let end = Instant::now() + Duration::from_secs(60);
        loop {
            let v = rx
                .recv_timeout(end.saturating_duration_since(Instant::now()))
                .expect("watch output");
            if v["state"]["action_id"] == id.as_str() && v["state"]["status"] == "running" {
                seen.push((
                    v["state"]["stage"].as_str().unwrap().to_owned(),
                    v["state"]["gate"].as_str().unwrap().to_owned(),
                ));
                break;
            }
        }
        fs::write(f.ctrl.join(format!("go-action-{n}")), "1").unwrap();
    }
    assert!(finish(controller).success());
    assert!(
        finish_viewer(&mut viewer),
        "watch must exit on its own once the run completes"
    );
    let last = rx.iter().last().unwrap();
    assert_eq!(last["state"]["status"], "complete");
    let order: Vec<_> = seen.iter().map(|(s, g)| format!("{s}/{g}")).collect();
    assert_eq!(
        order,
        [
            "validate/worker",
            "validate/reviewer",
            "validate/worker",
            "validate/reviewer",
            "report/worker",
            "report/reviewer"
        ]
    );

    let view = f.trace();
    assert_eq!(
        Fixture::action(&view, "action-1")["recorded_outcome"]["response_outcome"],
        "changes_required"
    );
    assert_eq!(Fixture::action(&view, "action-2")["attempt"], 2);
    assert!(view["actions"]
        .as_array()
        .unwrap()
        .iter()
        .all(|a| a["disposition"] == "committed"));
    let moves: Vec<_> = view["transitions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| {
            format!(
                "{}>{}",
                t["transition"]["from"].as_str().unwrap(),
                t["transition"]["to"].as_str().unwrap()
            )
        })
        .collect();
    assert_eq!(moves, ["validate>report", "report>complete"]);
    assert!(view["next_steps"][0].as_str().unwrap().contains("worktree"));
}
fn finish_viewer(viewer: &mut Child) -> bool {
    wait_for("watch to exit", || viewer.try_wait().unwrap().is_some());
    viewer.wait().unwrap().success()
}

#[test]
fn trace_spans_restart_and_separates_recorded_outcome_from_commit() {
    let f = Fixture::new(false);
    f.flag("hang", 0);
    let mut controller = f.spawn_run();
    f.started(0);
    controller.kill().unwrap(); // abrupt controller loss; the action process survives
    controller.wait().unwrap();
    let view = f.trace();
    assert_eq!(view["state"]["status"], "running");
    assert!(view["next_steps"].to_string().contains("stale"));
    assert!(view["liveness"]
        .as_str()
        .unwrap()
        .starts_with("not inferred"));
    // Cancellation needs a live lock holder: no blind request and no signal from a stale PID.
    let refused = f.cli(&[
        "cancel",
        f.run.to_str().unwrap(),
        "--expected-action",
        "action-0",
    ]);
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("stale"));
    assert!(!f.run.join("actions/action-0/cancel-request.json").exists());
    kill_group(&f.run, 0);
    assert!(
        !f.resume().wait().unwrap().success(),
        "uncertain work is never replayed"
    );

    // A response the controller refuses leaves a recorded outcome that was never committed.
    f.cli(&[
        "reset",
        f.run.to_str().unwrap(),
        "--acknowledge-external-effects",
    ]);
    f.flag("badjson", 1);
    f.go_all();
    let status = finish(f.resume());
    assert!(!status.success());
    let view = f.trace();
    assert_eq!(
        Fixture::action(&view, "action-0")["disposition"],
        "reset_not_committed"
    );
    let bad = Fixture::action(&view, "action-1");
    assert_eq!(bad["disposition"], "outcome_recorded_not_committed");
    // The state stays running, but a recorded failure ends `watch` and drops wait/cancel advice.
    let steps = view["next_steps"].to_string();
    assert!(steps.contains("failure is recorded") && steps.contains("reset"));
    assert!(!steps.contains("cancel") && !steps.contains("wait"));
    let mut watcher = f
        .cmd(&["watch", f.run.to_str().unwrap(), "--timeout-seconds", "30"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    wait_for("watch to stop on a recorded failure", || {
        watcher.try_wait().unwrap().is_some()
    });
    let mut shown = String::new();
    std::io::Read::read_to_string(&mut watcher.stdout.take().unwrap(), &mut shown).unwrap();
    assert!(!shown.contains("timeout reached") && shown.contains("failure is recorded"));
    assert!(bad["failure"]
        .as_str()
        .unwrap()
        .contains("invalid action response"));
    assert_eq!(view["history"]["controller_starts"], 2);
    let human = f.cli(&["trace", f.run.to_str().unwrap()]);
    let text = String::from_utf8_lossy(&human.stdout);
    assert!(
        !text.contains("not json"),
        "unparsed provider output must not be dumped"
    );
    assert!(text.contains("reset"));

    // Reset and resume continue from the recorded checkpoint.
    assert!(f
        .cli(&[
            "reset",
            f.run.to_str().unwrap(),
            "--acknowledge-external-effects"
        ])
        .status
        .success());
    fs::remove_file(f.ctrl.join("badjson-action-1")).unwrap();
    assert!(finish(f.resume()).success());
    assert_eq!(f.trace()["state"]["status"], "complete");
}

#[test]
fn approval_blocked_and_completed_states_have_distinct_guidance() {
    let f = Fixture::new(true);
    f.go_all();
    assert!(
        !finish(f.spawn_run()).success() || f.state()["state"]["status"] == "awaiting_approval"
    );
    let view = f.trace();
    assert_eq!(view["state"]["status"], "awaiting_approval");
    let step = view["next_steps"][0].as_str().unwrap().to_owned();
    let pending = &view["state"]["pending_approval"];
    assert!(
        step.contains("simon-says approve")
            && step.contains(pending["approval_id"].as_str().unwrap())
    );
    assert!(step.contains(pending["commit"].as_str().unwrap()));
    let args: Vec<String> = step.split_whitespace().skip(1).map(str::to_owned).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    assert!(
        f.cli(&args).status.success(),
        "advertised approval command must work"
    );
    let view = f.trace();
    assert_eq!(view["state"]["status"], "complete");
    assert_eq!(view["transitions"][0]["via"], "approval");
    assert!(view["next_steps"][0].as_str().unwrap().contains("worktree"));

    let blocked = Fixture::new(false);
    blocked.flag("block", 0);
    blocked.flag("block", 1);
    blocked.go_all();
    assert!(!finish(blocked.spawn_run()).success());
    let view = blocked.trace();
    assert_eq!(view["state"]["status"], "stopped");
    assert!(view["state"]["stop_reason"]
        .as_str()
        .unwrap()
        .contains("blocked"));
    assert!(view["next_steps"].to_string().contains("reset"));
    assert!(!view["next_steps"].to_string().contains("approve"));
}

#[test]
fn cancel_stops_a_real_long_running_action_and_blocks_later_dispatch() {
    let f = Fixture::new(false);
    f.flag("hang", 0);
    let controller = f.spawn_run();
    f.started(0);
    let receipt: Value =
        serde_json::from_slice(&fs::read(f.run.join("actions/action-0/process.json")).unwrap())
            .unwrap();
    let pgid = receipt["process_group"].as_i64().unwrap();
    assert!(!group_gone(pgid));

    let wrong = f.cli(&[
        "cancel",
        f.run.to_str().unwrap(),
        "--expected-action",
        "action-1",
    ]);
    assert!(!wrong.status.success());
    assert!(!f.run.join("actions/action-0/cancel-request.json").exists());
    let ok = f.cli(&[
        "cancel",
        f.run.to_str().unwrap(),
        "--expected-action",
        "action-0",
    ]);
    assert!(
        ok.status.success(),
        "{}",
        String::from_utf8_lossy(&ok.stderr)
    );
    assert!(!finish(controller).success());

    let state = f.state();
    assert_eq!(state["state"]["status"], "stopped");
    assert!(state["state"]["stop_reason"]
        .as_str()
        .unwrap()
        .starts_with("cancelled by operator"));
    assert!(group_gone(pgid), "owned process group must be gone");
    assert!(
        !f.run.join("actions/action-1").exists(),
        "nothing is dispatched after confirmed cancellation"
    );
    let dir = f.run.join("actions/action-0");
    assert!(
        !dir.join("outcome.json").exists(),
        "a cancelled action has no accepted outcome"
    );
    assert!(dir.join("stdout.txt").exists() && dir.join("cancel-outcome.json").exists());
    assert!(!f.resume().wait().unwrap().success());
    assert!(!f.run.join("actions/action-1").exists());

    let view = f.trace();
    let a = Fixture::action(&view, "action-0");
    assert_eq!(a["disposition"], "cancelled_not_committed");
    assert_eq!(a["cancel_outcome"]["result"], "confirmed");
    assert!(a["cancel_outcome"]["limits"]
        .as_str()
        .unwrap()
        .contains("external effects"));
    assert!(view["next_steps"].to_string().contains("reset"));
    // Cancelling something already ended is refused.
    assert!(!f
        .cli(&[
            "cancel",
            f.run.to_str().unwrap(),
            "--expected-action",
            "action-0"
        ])
        .status
        .success());

    // Existing explicit recovery still works and the cancelled outcome is never replayed implicitly.
    fs::remove_file(f.ctrl.join("hang-action-0")).unwrap();
    f.go_all();
    assert!(f
        .cli(&[
            "reset",
            f.run.to_str().unwrap(),
            "--acknowledge-external-effects"
        ])
        .status
        .success());
    assert!(finish(f.resume()).success());
}

#[test]
fn cancellation_races_never_pass_an_action_and_stale_requests_do_not_retarget() {
    // A request durable as the action exits wins over its otherwise valid result.
    let f = Fixture::new(false);
    f.flag("cancelat", 0);
    f.go_all();
    assert!(!finish(f.spawn_run()).success());
    let state = f.state();
    assert_eq!(state["state"]["status"], "stopped");
    assert_eq!(state["state"]["gate"], "worker");
    assert_eq!(state["state"]["stage"], "validate");
    assert!(state["state"]["candidate_commit"].is_null());
    assert!(!f.run.join("actions/action-1").exists());
    assert_eq!(
        Fixture::action(&f.trace(), "action-0")["cancel_request"]["disposition"],
        "honored_confirmed"
    );

    // A late request for a committed action never reaches the later in-flight action.
    let f = Fixture::new(false);
    f.flag("hang", 1);
    let controller = f.spawn_run();
    f.go_all();
    f.started(1);
    let late = f.cli(&[
        "cancel",
        f.run.to_str().unwrap(),
        "--expected-action",
        "action-0",
    ]);
    assert!(
        !late.status.success(),
        "request for an ended action is refused"
    );
    let digest = f.state()["snapshot_digest"].clone();
    let forged = serde_json::json!({"schema_version":1,"run_id":"run","action_id":"action-0","snapshot_digest":digest,"requested_at_unix":1,"requester_pid":0});
    fs::write(
        f.run.join("actions/action-0/cancel-request.json"),
        forged.to_string(),
    )
    .unwrap();
    let view = f.trace();
    assert_eq!(
        Fixture::action(&view, "action-0")["cancel_request"]["disposition"],
        "late_not_applied"
    );
    assert_eq!(view["state"]["action_id"], "action-1");
    assert_eq!(f.state()["state"]["status"], "running");
    // The in-flight action stops only on its own request.
    assert!(f
        .cli(&[
            "cancel",
            f.run.to_str().unwrap(),
            "--expected-action",
            "action-1"
        ])
        .status
        .success());
    assert!(!finish(controller).success());
    let view = f.trace();
    assert_eq!(
        Fixture::action(&view, "action-0")["disposition"],
        "committed"
    );
    assert_eq!(
        Fixture::action(&view, "action-1")["disposition"],
        "cancelled_not_committed"
    );
    assert!(!f.run.join("actions/action-2").exists());
}

#[test]
fn invalid_request_is_refused_and_published_request_is_a_single_file() {
    use std::os::unix::fs::MetadataExt;
    let f = Fixture::new(false);
    f.flag("hang", 0);
    let controller = f.spawn_run();
    f.started(0);
    let request = f.run.join("actions/action-0/cancel-request.json");
    // An oversized file is ignored by the controller and never reported as a request.
    fs::write(&request, "x".repeat(5000)).unwrap();
    let refused = f.cli(&[
        "cancel",
        f.run.to_str().unwrap(),
        "--expected-action",
        "action-0",
    ]);
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("no request was made"));
    let view = f.trace();
    assert_eq!(
        Fixture::action(&view, "action-0")["cancel_request"]["disposition"],
        "invalid_or_incomplete"
    );
    assert_eq!(view["state"]["status"], "running");
    fs::remove_file(&request).unwrap();
    let ok = f.cli(&[
        "cancel",
        f.run.to_str().unwrap(),
        "--expected-action",
        "action-0",
    ]);
    assert!(ok.status.success());
    assert!(String::from_utf8_lossy(&ok.stdout).contains("published"));
    assert_eq!(request.metadata().map(|m| m.nlink()).ok(), Some(1));
    let again = f.cli(&[
        "cancel",
        f.run.to_str().unwrap(),
        "--expected-action",
        "action-0",
    ]);
    assert!(
        String::from_utf8_lossy(&again.stdout).contains("already exists")
            || !again.status.success()
    );
    assert!(!finish(controller).success());
    assert_eq!(f.trace()["state"]["status"], "stopped");
}
