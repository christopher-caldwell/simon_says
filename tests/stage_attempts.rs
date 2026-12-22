//! Stage `max_attempts`: Simon counts its own Worker dispatches and nothing inside them.
use simon_says::{
    routing::{Gate, Response, State, Status},
    Workflow,
};
use std::{fs, path::Path};

fn workflow(extra: &str) -> Workflow {
    let t = fs::read_to_string("examples/basic/workflow.toml")
        .unwrap()
        .replace(
            "max_review_cycles = 3",
            &format!("max_review_cycles = 3\n{extra}"),
        );
    Workflow::parse_and_validate(&t, Path::new("examples/basic"))
        .unwrap()
        .0
}
fn respond(
    s: &mut State,
    w: &Workflow,
    outcome: &str,
    candidate: Option<&str>,
    inspected: Option<&str>,
) {
    s.start("id".into()).unwrap();
    s.apply(
        w,
        Response {
            action_id: "id".into(),
            outcome: outcome.into(),
            report: "r".into(),
            candidate_commit: candidate.map(str::to_string),
            inspected_commit: inspected.map(str::to_string),
            route: None,
            question: None,
        },
    )
    .unwrap();
}

#[test]
fn omitted_budget_never_blocks_and_old_state_loads() {
    let w = workflow("");
    let mut s = State::new(&w, "base".into());
    for n in 0..6 {
        assert!(!s.attempt_budget_exhausted(&w.stages["validate"]));
        respond(&mut s, &w, "complete", Some(&format!("c{n}")), None);
        respond(&mut s, &w, "changes_required", None, Some(&format!("c{n}")));
        if s.status != Status::Ready {
            break;
        }
    }
    assert!(s.stage_attempts >= 3);
    let mut old = serde_json::to_value(&s).unwrap();
    old.as_object_mut().unwrap().remove("stage_attempts");
    assert_eq!(
        serde_json::from_value::<State>(old).unwrap().stage_attempts,
        0
    );
}

#[test]
fn counts_worker_dispatches_only_and_blocks_before_the_next() {
    let w = workflow("max_attempts = 2");
    let stage = &w.stages["validate"];
    let mut s = State::new(&w, "base".into());
    respond(&mut s, &w, "complete", Some("c1"), None); // worker 1
    assert_eq!((s.gate, s.stage_attempts), (Gate::Reviewer, 1)); // reviewer is not counted
    assert!(!s.attempt_budget_exhausted(stage)); // and is never blocked
    respond(&mut s, &w, "changes_required", None, Some("c1"));
    assert_eq!(s.gate, Gate::Worker);
    assert!(!s.attempt_budget_exhausted(stage));
    respond(&mut s, &w, "complete", Some("c2"), None); // worker 2
    respond(&mut s, &w, "changes_required", None, Some("c2"));
    assert_eq!(s.stage_attempts, 2);
    assert!(s.attempt_budget_exhausted(stage));
}

#[test]
fn survives_serialization_and_clears_only_when_the_stage_advances() {
    let w = workflow("max_attempts = 2");
    let mut s = State::new(&w, "base".into());
    respond(&mut s, &w, "complete", Some("c1"), None);
    respond(&mut s, &w, "changes_required", None, Some("c1"));
    let mut s: State = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
    assert_eq!(s.stage_attempts, 1);
    respond(&mut s, &w, "complete", Some("c2"), None);
    respond(&mut s, &w, "pass", None, Some("c2"));
    assert_eq!(s.stage, "report");
    assert_eq!(s.stage_attempts, 0);
}

#[test]
fn rejects_out_of_range_budget() {
    for bad in ["max_attempts = 0", "max_attempts = 101"] {
        let t = fs::read_to_string("examples/basic/workflow.toml")
            .unwrap()
            .replace(
                "max_review_cycles = 3",
                &format!("max_review_cycles = 3\n{bad}"),
            );
        let e = Workflow::parse_and_validate(&t, Path::new("examples/basic")).unwrap_err();
        assert!(
            format!("{e:#}").contains("max_attempts must be 1..=100"),
            "{e:#}"
        );
    }
}

#[cfg(target_os = "macos")]
mod cli {
    use std::{
        fs,
        path::{Path, PathBuf},
        process::{Command, Output},
    };
    fn git(repo: &Path, args: &[&str]) {
        let o = Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(args)
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    }
    fn cli(args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_simon-says"))
            .args(args)
            .output()
            .unwrap()
    }
    fn state(r: &Path) -> serde_json::Value {
        serde_json::from_slice(&cli(&["status", r.to_str().unwrap()]).stdout).unwrap()
    }
    /// Reviewer of `validate` always asks for changes. The Worker retries internally three
    /// times per dispatch, committing each try; Simon must see one dispatch. With
    /// `crash_first`, dispatch one dies uncertain.
    fn setup(crash_first: bool) -> (tempfile::TempDir, PathBuf, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let (p, r) = (tmp.path().join("project"), tmp.path().join("run"));
        fs::create_dir(&p).unwrap();
        for e in fs::read_dir("examples/data-report").unwrap() {
            let e = e.unwrap();
            if e.path().is_file() {
                fs::copy(e.path(), p.join(e.file_name())).unwrap();
            }
        }
        let wf = fs::read_to_string(p.join("workflow.toml"))
            .unwrap()
            .replacen(
                "max_review_cycles = 3",
                "max_review_cycles = 9\nmax_attempts = 2",
                1,
            );
        fs::write(p.join("workflow.toml"), wf).unwrap();
        let mut script = fs::read_to_string(p.join("workflow_action.py")).unwrap();
        script = script.replace(
            "        Path(path).write_text(json.dumps(expected, indent=2) + \"\\n\")\n        subprocess.run([\"git\", \"add\", \"--\", path], check=True)\n        subprocess.run([\"git\", \"-c\", \"user.name=Simon Says Fixture\", \"-c\", \"user.email=fixture@example.invalid\", \"commit\", \"-m\", f\"Create {path}\"], check=True, stdout=subprocess.DEVNULL)\n",
            "        if os.environ.get('CRASH') and packet['action_id'] == 'action-0':\n            sys.exit(7)\n        for n in range(3):\n            Path(path).write_text(json.dumps(expected, indent=2) + \"\\n\" + ' ' * n)\n            subprocess.run([\"git\", \"add\", \"--\", path], check=True)\n            subprocess.run([\"git\", \"-c\", \"user.name=Simon Says Fixture\", \"-c\", \"user.email=fixture@example.invalid\", \"commit\", \"-m\", f\"internal try {n}\"], check=True, stdout=subprocess.DEVNULL)\n");
        assert!(script.contains("internal try"));
        script = script.replace(
            "        if actual != expected:",
            "        if stage == 'validate' or actual != expected:",
        );
        let _ = crash_first; // the script reads CRASH from the file name below instead of env
        if crash_first {
            script = script.replace("os.environ.get('CRASH')", "True");
        } else {
            script = script.replace("os.environ.get('CRASH')", "False");
        }
        fs::write(p.join("workflow_action.py"), script).unwrap();
        git(&p, &["init", "-q"]);
        git(&p, &["config", "user.name", "Test"]);
        git(&p, &["config", "user.email", "test@example.invalid"]);
        git(&p, &["add", "."]);
        git(&p, &["commit", "-qm", "baseline"]);
        (tmp, p, r)
    }
    fn run(p: &Path, r: &Path) -> Output {
        cli(&[
            "run",
            p.join("workflow.toml").to_str().unwrap(),
            "--project",
            p.to_str().unwrap(),
            "--run-dir",
            r.to_str().unwrap(),
        ])
    }

    #[test]
    fn opaque_internal_retries_count_once_and_exhaustion_is_final() {
        let (_t, p, r) = setup(false);
        assert!(!run(&p, &r).status.success());
        let s = state(&r);
        assert_eq!(s["state"]["status"], "stopped");
        assert_eq!(s["state"]["stop_reason"], "stage attempt budget exhausted");
        assert_eq!(s["state"]["stage_attempts"], 2);
        // Two dispatches, each with three internal commits Simon never inspected or limited.
        let log = Command::new("git")
            .args([
                "-C",
                r.join("worktree").to_str().unwrap(),
                "log",
                "--format=%s",
            ])
            .output()
            .unwrap();
        let log = String::from_utf8_lossy(&log.stdout);
        assert_eq!(log.matches("internal try").count(), 6, "{log}");
        // workers action-0, action-2; reviewers action-1, action-3; nothing dispatched after.
        assert!(r.join("actions/action-3").exists() && !r.join("actions/action-4").exists());
        let t = cli(&["trace", r.to_str().unwrap(), "--json"]);
        let t: serde_json::Value = serde_json::from_slice(&t.stdout).unwrap();
        assert_eq!(
            (
                t["state"]["stage_attempts"].as_u64(),
                t["state"]["max_attempts"].as_u64()
            ),
            (Some(2), Some(2))
        );
        // Resume and reset cannot authorize another dispatch.
        assert!(!cli(&["resume", r.to_str().unwrap()]).status.success());
        let reset = cli(&[
            "reset",
            r.to_str().unwrap(),
            "--acknowledge-external-effects",
        ]);
        assert!(!reset.status.success());
        assert!(String::from_utf8_lossy(&reset.stderr).contains("budget is exhausted"));
        assert!(!r.join("actions/action-4").exists());
        assert_eq!(state(&r)["state"]["stage_attempts"], 2);
    }

    #[test]
    fn interrupted_dispatch_stays_spent_after_reset_and_resume() {
        let (_t, p, r) = setup(true);
        assert!(!run(&p, &r).status.success());
        assert_eq!(state(&r)["state"]["status"], "running");
        assert_eq!(state(&r)["state"]["stage_attempts"], 1);
        assert!(cli(&[
            "reset",
            r.to_str().unwrap(),
            "--acknowledge-external-effects"
        ])
        .status
        .success());
        assert_eq!(state(&r)["state"]["stage_attempts"], 1); // reset refunds nothing
        assert!(!cli(&["resume", r.to_str().unwrap()]).status.success());
        let s = state(&r);
        // Second dispatch (action-1) was the last; its review requested changes; third is blocked.
        assert_eq!(s["state"]["stage_attempts"], 2);
        assert_eq!(s["state"]["stop_reason"], "stage attempt budget exhausted");
        assert!(!r.join("actions/action-3").exists());
    }
}
