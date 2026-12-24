#![cfg(target_os = "macos")]
//! `run --agent-fixtures`: scripted native agents through the real controller, offline.
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output},
};

struct Env {
    _tmp: tempfile::TempDir,
    project: PathBuf,
    run: PathBuf,
    bin: PathBuf,
    marker: PathBuf,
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
/// Project from examples/agent-fixtures (workflow unchanged). `codex` and `claude` on PATH are
/// poison: if either is ever launched it leaves a marker file.
fn setup(fixtures: &str) -> Env {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("project");
    fs::create_dir(&project).unwrap();
    for e in fs::read_dir("examples/agent-fixtures").unwrap() {
        let e = e.unwrap();
        if e.path().is_file() && e.file_name() != "README.md" {
            fs::copy(e.path(), project.join(e.file_name())).unwrap();
        }
    }
    fs::write(project.join("fixtures.json"), fixtures).unwrap();
    git(&project, &["init", "-q"]);
    git(&project, &["config", "user.name", "Test"]);
    git(&project, &["config", "user.email", "test@example.invalid"]);
    git(&project, &["add", "."]);
    git(&project, &["commit", "-qm", "baseline"]);
    let bin = tmp.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let marker = tmp.path().join("live-provider-launched");
    for name in ["codex", "claude"] {
        let path = bin.join(name);
        fs::write(
            &path,
            format!("#!/bin/sh\ntouch {}\nexit 1\n", marker.display()),
        )
        .unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    Env {
        run: tmp.path().join("run"),
        _tmp: tmp,
        project,
        bin,
        marker,
    }
}
impl Env {
    fn cli(&self, args: &[&str]) -> Output {
        let path = format!("{}:{}", self.bin.display(), std::env::var("PATH").unwrap());
        Command::new(env!("CARGO_BIN_EXE_simon-says"))
            .env("PATH", path)
            .args(args)
            .output()
            .unwrap()
    }
    fn run(&self, fixtures: bool) -> Output {
        let wf = self.project.join("workflow.toml");
        let fx = self.project.join("fixtures.json");
        let mut a = vec![
            "run",
            wf.to_str().unwrap(),
            "--project",
            self.project.to_str().unwrap(),
            "--run-dir",
            self.run.to_str().unwrap(),
        ];
        if fixtures {
            a.extend(["--agent-fixtures", fx.to_str().unwrap()]);
        }
        self.cli(&a)
    }
    fn trace(&self) -> serde_json::Value {
        serde_json::from_slice(
            &self
                .cli(&["trace", self.run.to_str().unwrap(), "--json"])
                .stdout,
        )
        .unwrap()
    }
    fn action(&self, n: usize, file: &str) -> serde_json::Value {
        serde_json::from_slice(
            &fs::read(self.run.join(format!("actions/action-{n}/{file}"))).unwrap(),
        )
        .unwrap()
    }
    fn reset(&self) -> Output {
        self.cli(&[
            "reset",
            self.run.to_str().unwrap(),
            "--acknowledge-external-effects",
        ])
    }
    fn resume(&self) -> Output {
        self.cli(&["resume", self.run.to_str().unwrap()])
    }
    fn stderr(o: &Output) -> String {
        String::from_utf8_lossy(&o.stderr).into_owned()
    }
}
fn worker(report: &str, content: &str) -> String {
    format!(
        r#"{{"stage":"draft","gate":"worker","role":"writer","outcome":"complete","report":"{report}","writes":{{"result.json":{}}}}}"#,
        serde_json::to_string(content).unwrap()
    )
}
fn reviewer(outcome: &str, report: &str) -> String {
    format!(
        r#"{{"stage":"draft","gate":"reviewer","role":"checker","outcome":"{outcome}","report":"{report}"}}"#
    )
}
fn file(entries: &[String]) -> String {
    format!(
        r#"{{"schema_version":1,"responses":[{}]}}"#,
        entries.join(",")
    )
}
const GOOD: &str = "{\"summary\": \"ok\"}\n";
const BAD: &str = "{\"summary\": \"\"}\n";

#[test]
fn example_runs_rejection_then_correction_with_no_live_provider() {
    let e = setup(&fs::read_to_string("examples/agent-fixtures/fixtures.json").unwrap());
    let o = e.run(true);
    assert!(o.status.success(), "{}", Env::stderr(&o));
    let t = e.trace();
    assert_eq!(t["state"]["status"], "complete");
    assert_eq!(t["agent_fixtures"]["served"], 4);
    assert_eq!(e.action(4, "packet.json")["role"], "gate");
    assert_eq!(e.action(0, "invocation.json")["adapter"], "fixture");
    assert_eq!(e.action(3, "invocation.json")["fixture"]["index"], 3);
    // The correction Worker received the scripted review feedback in the normal packet.
    assert!(e.action(2, "packet.json")["feedback"]
        .to_string()
        .contains("Make the summary specific."));
    // The Reviewer inspected the real candidate, not a scripted identity.
    let packet = e.action(1, "packet.json");
    let reviewed: serde_json::Value =
        serde_json::from_str(e.action(1, "outcome.json")["response"].as_str().unwrap()).unwrap();
    assert_eq!(reviewed["inspected_commit"], packet["candidate_commit"]);
    assert_eq!(
        fs::read_to_string(e.run.join("worktree/result.json")).unwrap(),
        "{\"summary\": \"draft two, specific\"}\n"
    );
    assert!(!e.marker.exists(), "a live provider was launched");
    assert!(
        String::from_utf8_lossy(&e.cli(&["trace", e.run.to_str().unwrap()]).stdout)
            .contains("agent fixtures:")
    );
}

#[test]
fn max_attempts_blocks_the_extra_dispatch() {
    let e = setup(&file(&[
        worker("a", GOOD),
        reviewer("changes_required", "no"),
        worker("b", GOOD),
        reviewer("changes_required", "no"),
        worker("c", GOOD),
        reviewer("pass", "ok"),
    ]));
    assert!(!e.run(true).status.success());
    let t = e.trace();
    assert_eq!(t["state"]["status"], "stopped");
    assert_eq!(t["state"]["stop_reason"], "stage attempt budget exhausted");
    assert_eq!(
        (
            t["state"]["stage_attempts"].as_u64(),
            t["agent_fixtures"]["served"].as_u64()
        ),
        (Some(2), Some(4))
    );
    assert!(!e.run.join("actions/action-4").exists());
    assert!(!e.resume().status.success());
    assert!(!e.reset().status.success());
    assert!(!e.marker.exists());
}

const BLOCKED: &str =
    r#"{"stage":"draft","gate":"worker","role":"writer","outcome":"blocked","report":""}"#;

#[test]
fn command_gate_blocks_a_bad_scripted_result() {
    let e = setup(&file(&[worker("bad", BAD), reviewer("pass", "ok")]));
    let _ = e.run(true);
    let t = e.trace();
    assert_eq!(t["state"]["status"], "stopped");
    assert_eq!(t["state"]["stage"], "verify");
    assert!(!e.marker.exists());
}

#[test]
fn blocked_script_keeps_sequence_and_budget_across_reset() {
    let e = setup(&file(&[
        BLOCKED.into(),
        worker("good", GOOD),
        reviewer("pass", "ok"),
    ]));
    let _ = e.run(true);
    assert_eq!(e.trace()["state"]["status"], "stopped");
    // The source file can no longer change the run: it is frozen.
    fs::write(e.project.join("fixtures.json"), "not json").unwrap();
    assert!(!e.resume().status.success()); // stopped: no replay
    assert!(e.reset().status.success());
    let o = e.resume();
    assert!(o.status.success(), "{}", Env::stderr(&o));
    let t = e.trace();
    assert_eq!(t["state"]["status"], "complete");
    assert_eq!(t["agent_fixtures"]["served"], 3);
    // Response 0 was not served again after the reset: indexes follow action order.
    assert_eq!(e.action(0, "invocation.json")["fixture"]["index"], 0);
    assert_eq!(e.action(1, "invocation.json")["fixture"]["index"], 1);
    assert!(!e.marker.exists());
}

#[test]
fn reset_never_gives_back_a_spent_attempt() {
    let e = setup(&file(&[
        BLOCKED.into(),
        BLOCKED.into(),
        worker("good", GOOD),
        reviewer("pass", "ok"),
    ]));
    let _ = e.run(true);
    assert!(e.reset().status.success());
    let _ = e.resume(); // second dispatch
    assert!(e.reset().status.success());
    let _ = e.resume();
    let t = e.trace();
    assert_eq!(t["state"]["stop_reason"], "stage attempt budget exhausted");
    assert_eq!(t["agent_fixtures"]["served"], 2); // the third response was never used
    assert!(!e.marker.exists());
}

#[test]
fn exhausted_or_mismatched_fixtures_fail_closed_without_a_live_agent() {
    let e = setup(&file(&[worker("only", GOOD)]));
    let o = e.run(true);
    assert!(!o.status.success());
    assert!(
        Env::stderr(&o).contains("agent fixtures exhausted"),
        "{}",
        Env::stderr(&o)
    );
    assert!(Env::stderr(&o).contains("no live agent"));
    assert!(!e.run.join("actions/action-1").exists());
    assert!(!e.marker.exists());

    let e = setup(&file(&[reviewer("pass", "wrong order")]));
    let o = e.run(true);
    assert!(!o.status.success());
    assert!(
        Env::stderr(&o).contains("but the next action is draft Worker"),
        "{}",
        Env::stderr(&o)
    );
    assert!(!e.run.join("actions/action-0").exists());
    assert!(!e.marker.exists());
}

#[test]
fn unsupported_fixtures_are_rejected_before_a_run_exists() {
    for (bad, needle) in [
        (
            r#"{"schema_version":1,"responses":[{"stage":"draft","gate":"worker","role":"writer","outcome":"clarify","report":"x"}]}"#,
            "not supported for worker",
        ),
        (
            r#"{"schema_version":1,"responses":[{"stage":"draft","gate":"worker","role":"writer","outcome":"complete","report":"x","writes":{"instructions.md":"x"}}]}"#,
            "is a frozen project file",
        ),
        (
            r#"{"schema_version":1,"responses":[{"stage":"draft","gate":"worker","role":"writer","outcome":"complete","report":"x","writes":{"../escape":"x"}}]}"#,
            "escape",
        ),
        (
            r#"{"schema_version":1,"responses":[{"stage":"draft","gate":"reviewer","role":"checker","outcome":"pass","report":"x","writes":{"result.json":"x"}}]}"#,
            "only for a worker",
        ),
        (
            r#"{"schema_version":1,"responses":[{"stage":"draft","gate":"worker","role":"other","outcome":"complete","report":"x"}]}"#,
            "role is",
        ),
        (
            r#"{"schema_version":1,"responses":[],"extra":1}"#,
            "unknown field",
        ),
    ] {
        let e = setup(bad);
        let o = e.run(true);
        assert!(!o.status.success(), "{bad}");
        assert!(
            Env::stderr(&o).to_lowercase().contains(needle),
            "{needle}: {}",
            Env::stderr(&o)
        );
        assert!(!e.run.exists(), "run directory created for {bad}");
    }
}

#[test]
fn command_only_workflows_are_not_scripted() {
    let tmp = tempfile::tempdir().unwrap();
    let (p, r) = (tmp.path().join("p"), tmp.path().join("r"));
    fs::create_dir(&p).unwrap();
    for e in fs::read_dir("examples/data-report").unwrap() {
        let e = e.unwrap();
        if e.path().is_file() {
            fs::copy(e.path(), p.join(e.file_name())).unwrap();
        }
    }
    fs::write(p.join("f.json"), r#"{"schema_version":1,"responses":[]}"#).unwrap();
    git(&p, &["init", "-q"]);
    git(&p, &["add", "."]);
    git(
        &p,
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@e.invalid",
            "commit",
            "-qm",
            "b",
        ],
    );
    let o = Command::new(env!("CARGO_BIN_EXE_simon-says"))
        .args([
            "run",
            p.join("workflow.toml").to_str().unwrap(),
            "--project",
            p.to_str().unwrap(),
            "--run-dir",
            r.to_str().unwrap(),
            "--agent-fixtures",
            p.join("f.json").to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!o.status.success());
    assert!(!r.exists());
}

#[test]
fn omitting_the_option_still_launches_the_native_provider() {
    let e = setup(&file(&[worker("unused", GOOD)]));
    let _ = e.run(false);
    assert!(
        e.marker.exists(),
        "without --agent-fixtures the native adapter must be used as before"
    );
}

#[test]
fn command_gate_rejects_a_result_left_out_of_the_commit() {
    let e = setup(&fs::read_to_string("examples/agent-fixtures/fixtures.json").unwrap());
    fs::write(e.project.join(".gitignore"), "result.json\n").unwrap();
    git(&e.project, &["add", ".gitignore"]);
    git(&e.project, &["commit", "-qm", "ignore the result"]);
    let out = e.run(true);
    assert!(!out.status.success());
    assert_eq!(e.trace()["state"]["status"], "stopped");
}
