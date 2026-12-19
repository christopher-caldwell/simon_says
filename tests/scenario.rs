//! Scenario runner behavior. Scenarios use no provider, command or Git.
use simon_says::{
    routing::{Response, State, Status},
    Workflow,
};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

fn cli(args: &[&Path]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_simon-says"))
        .args(args)
        .output()
        .unwrap()
}
fn scenario(path: &str) -> Output {
    cli(&[Path::new("scenario"), Path::new(path)])
}
fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}
fn all_example_scenarios() -> Vec<PathBuf> {
    let mut found = Vec::new();
    for dir in fs::read_dir("examples/scenarios").unwrap() {
        for file in fs::read_dir(dir.unwrap().path()).unwrap() {
            found.push(file.unwrap().path());
        }
    }
    found.sort();
    found
}
/// Copy `examples/<name>` (files only) and a scenario beside it, preserving relative paths.
fn copy_with_scenario(temp: &Path, name: &str, scenario_file: &str) -> PathBuf {
    let workflow = temp.join(name);
    fs::create_dir(&workflow).unwrap();
    for entry in fs::read_dir(format!("examples/{name}")).unwrap() {
        let entry = entry.unwrap();
        fs::copy(entry.path(), workflow.join(entry.file_name())).unwrap();
    }
    let dir = temp.join("scenarios").join(name);
    fs::create_dir_all(&dir).unwrap();
    let copy = dir.join(scenario_file);
    fs::copy(format!("examples/scenarios/{name}/{scenario_file}"), &copy).unwrap();
    // The examples use ../../<name>/workflow.toml, which holds in this layout too.
    copy
}

#[test]
fn every_example_scenario_passes_and_states_its_limits() {
    let files = all_example_scenarios();
    assert!(files.len() >= 14);
    for file in files {
        let out = scenario(file.to_str().unwrap());
        assert!(
            out.status.success(),
            "{}: {}",
            file.display(),
            text(&out.stderr)
        );
        let stdout = text(&out.stdout);
        assert!(stdout.contains("PASSED"), "{stdout}");
        assert!(
            stdout.contains("Not performed: providers, commands, Git"),
            "{stdout}"
        );
    }
}

#[test]
fn preflight_report_lists_routes_and_bounds_and_plain_validate_is_unchanged() {
    let bin = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_simon-says"))
            .args(args)
            .output()
            .unwrap()
    };
    let plain = bin(&["validate", "examples/dynamic-repair/workflow.toml"]);
    assert!(plain.status.success());
    let plain = text(&plain.stdout);
    assert_eq!(plain.lines().count(), 1);
    assert!(plain.starts_with("valid: "));
    let report = bin(&[
        "validate",
        "examples/dynamic-repair/workflow.toml",
        "--report",
    ]);
    let report = text(&report.stdout);
    for expected in [
        "max_stage_transitions: 4",
        "route issues -> repair",
        "route clean -> complete",
        "route selector: reviewer",
        "unblocker: stop (command); one retry per blocked attempt",
        "reviewer: quality_reviewer (command); max_review_cycles 2",
    ] {
        assert!(
            report.contains(expected),
            "missing {expected:?} in\n{report}"
        );
    }
    let direct = text(
        &bin(&[
            "validate",
            "examples/report-handoff/workflow.toml",
            "--report",
        ])
        .stdout,
    );
    assert!(
        direct.contains("reviewer: none (direct handoff"),
        "{direct}"
    );
    assert!(
        direct.contains("unblocker: none (a blocked action stops)"),
        "{direct}"
    );
}

#[test]
fn repair_that_ends_instead_of_rerunning_validates_but_fails_the_scenario() {
    let temp = tempfile::tempdir().unwrap();
    let scenario_file =
        copy_with_scenario(temp.path(), "dynamic-repair", "reviewed-repair-loop.toml");
    let workflow = temp.path().join("dynamic-repair/workflow.toml");
    let original = fs::read_to_string(&workflow).unwrap();
    let edited = original.replace("on_pass = \"simulate\"", "on_pass = \"complete\"");
    assert_ne!(original, edited);
    fs::write(&workflow, edited).unwrap();
    // Structurally valid: the validator accepts it.
    let valid = cli(&[Path::new("validate"), &workflow]);
    assert!(valid.status.success(), "{}", text(&valid.stderr));
    // The expected path fails with the step, expectation and actual value.
    let out = cli(&[Path::new("scenario"), &scenario_file]);
    assert!(!out.status.success());
    let stderr = text(&out.stderr);
    assert!(
        stderr.contains("step 6: transition destination: expected simulate, actual complete"),
        "{stderr}"
    );
}

#[test]
fn scenario_runs_no_domain_command_and_writes_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let scenario_file =
        copy_with_scenario(temp.path(), "dynamic-repair", "reviewed-repair-loop.toml");
    let workflow = temp.path().join("dynamic-repair/workflow.toml");
    let marker = temp.path().join("ran-a-command");
    let original = fs::read_to_string(&workflow).unwrap();
    let mut edited = String::new();
    for line in original.lines() {
        if line.starts_with("argv = ") {
            edited.push_str(&format!(
                "argv = [\"/bin/sh\", \"-c\", \"touch {}\"]\n",
                marker.display()
            ));
        } else {
            edited.push_str(line);
            edited.push('\n');
        }
    }
    fs::write(&workflow, edited).unwrap();
    let before: Vec<_> = walk(temp.path());
    let out = cli(&[Path::new("scenario"), &scenario_file]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(!marker.exists(), "a role command ran");
    assert_eq!(before, walk(temp.path()), "scenario changed the filesystem");
}
fn walk(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            found.push(path.clone());
            if path.is_dir() {
                pending.push(path);
            }
        }
    }
    found.sort();
    found
}

fn write_scenario(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(
        &path,
        format!(
            "schema_version = 1\nname = \"t\"\nworkflow = \"{}/examples/dynamic-repair/workflow.toml\"\n{body}",
            env!("CARGO_MANIFEST_DIR")
        ),
    )
    .unwrap();
    path
}
fn fails_with(body: &str, expected: &[&str]) {
    let temp = tempfile::tempdir().unwrap();
    let file = write_scenario(temp.path(), "s.toml", body);
    let out = cli(&[Path::new("scenario"), &file]);
    assert!(
        !out.status.success(),
        "unexpectedly passed:\n{}",
        text(&out.stdout)
    );
    let stderr = text(&out.stderr);
    for part in expected {
        assert!(stderr.contains(part), "missing {part:?} in {stderr}");
    }
}

#[test]
fn assertion_failures_are_nonzero_with_expected_and_actual() {
    // Wrong expected stage/gate.
    fails_with(
        "expect = { status = \"complete\" }\n[[steps]]\nstage = \"repair\"\ngate = \"worker\"\noutcome = \"complete\"\n",
        &["step 1: stage: expected repair, actual simulate"],
    );
    fails_with(
        "expect = { status = \"complete\" }\n[[steps]]\nstage = \"simulate\"\ngate = \"reviewer\"\noutcome = \"pass\"\n",
        &["step 1: gate: expected reviewer, actual worker"],
    );
    // Wrong route assertion.
    fails_with(
        "expect = { status = \"complete\" }\n[[steps]]\nstage = \"simulate\"\ngate = \"worker\"\noutcome = \"complete\"\n[[steps]]\nstage = \"simulate\"\ngate = \"reviewer\"\noutcome = \"pass\"\nroute = \"issues\"\nthen = { route = \"clean\" }\n",
        &["step 2: selected route: expected clean, actual issues"],
    );
    // Wrong checkpoint assertion.
    fails_with(
        "expect = { status = \"complete\" }\n[[steps]]\nstage = \"simulate\"\ngate = \"worker\"\noutcome = \"complete\"\nthen = { checkpoint = \"advanced\" }\n",
        &["accepted checkpoint: expected advanced, actual unchanged"],
    );
    // Truncated scenario is never a silent pass.
    fails_with(
        "expect = { status = \"complete\" }\n[[steps]]\nstage = \"simulate\"\ngate = \"worker\"\noutcome = \"complete\"\n",
        &["ended before a terminal state", "simulate/reviewer"],
    );
    // Unexpected stop, and unexpected rejection.
    fails_with(
        "expect = { status = \"complete\" }\n[[steps]]\nstage = \"simulate\"\ngate = \"worker\"\noutcome = \"blocked\"\n[[steps]]\nstage = \"simulate\"\ngate = \"unblocker\"\noutcome = \"blocked\"\n",
        &["final status: expected complete, actual stopped (unblocker blocked)"],
    );
    fails_with(
        "expect = { status = \"complete\" }\n[[steps]]\nstage = \"simulate\"\ngate = \"worker\"\noutcome = \"complete\"\ncandidate_commit = \"\"\n",
        &["unexpected rejection", "candidate commit"],
    );
    // An expected rejection that is accepted instead.
    fails_with(
        "expect = { status = \"rejected\" }\n[[steps]]\nstage = \"simulate\"\ngate = \"worker\"\noutcome = \"complete\"\nthen = { rejected = \"anything\" }\n",
        &["expected rejection containing \"anything\", actual response was accepted"],
    );
    // Extra steps after a terminal state or a rejection.
    fails_with(
        "expect = { status = \"stopped\" }\n[[steps]]\nstage = \"simulate\"\ngate = \"worker\"\noutcome = \"blocked\"\n[[steps]]\nstage = \"simulate\"\ngate = \"unblocker\"\noutcome = \"blocked\"\n[[steps]]\nstage = \"simulate\"\ngate = \"worker\"\noutcome = \"complete\"\n",
        &["step 3: unexpected extra step: workflow is already stopped"],
    );
    fails_with(
        "expect = { status = \"rejected\" }\n[[steps]]\nstage = \"simulate\"\ngate = \"worker\"\noutcome = \"blocked\"\ncandidate_commit = \"x\"\nthen = { rejected = \"cannot report\" }\n[[steps]]\nstage = \"simulate\"\ngate = \"worker\"\noutcome = \"complete\"\n",
        &["step 2: unexpected extra step after the controller rejected"],
    );
    // Final assertions on budget and reason.
    fails_with(
        "expect = { status = \"stopped\", reason = \"other\" }\n[[steps]]\nstage = \"simulate\"\ngate = \"worker\"\noutcome = \"blocked\"\n[[steps]]\nstage = \"simulate\"\ngate = \"unblocker\"\noutcome = \"blocked\"\n",
        &["final reason: expected text containing \"other\""],
    );
}

#[test]
fn malformed_or_oversized_scenarios_are_rejected() {
    fails_with(
        "expect = { status = \"complete\" }\nsurprise = 1\n",
        &["parse scenario"],
    );
    fails_with(
        "expect = { status = \"complete\" }\n[[steps]]\nstage = \"simulate\"\ngate = \"worker\"\n",
        &["set outcome or raw"],
    );
    fails_with(
        "expect = { status = \"complete\" }\n[[steps]]\nstage = \"simulate\"\ngate = \"worker\"\noutcome = \"complete\"\nraw = \"{}\"\n",
        &["raw cannot be combined"],
    );
    for extra in [
        "route = \"garbage\"",
        "report = \"x\"",
        "candidate_commit = \"c\"",
        "action_id = \"a\"",
    ] {
        fails_with(
            &format!("expect = {{ status = \"rejected\" }}\n[[steps]]\nstage = \"simulate\"\ngate = \"worker\"\nraw = '{{}}'\n{extra}\n"),
            &["raw cannot be combined"],
        );
    }
    fails_with(
        "expect = { status = \"rejected\" }\n[[steps]]\nstage = \"simulate\"\ngate = \"worker\"\nraw = \"x\"\nthen = { rejected = \"invalid\", status = \"complete\" }\n",
        &["then.rejected cannot be combined"],
    );
    fails_with(
        "expect = { status = \"rejected\" }\n[[steps]]\nstage = \"simulate\"\ngate = \"worker\"\nraw = \"x\"\nthen = { rejected = \"\" }\n",
        &["then.rejected must not be empty"],
    );
    let step = "[[steps]]\nstage = \"simulate\"\ngate = \"worker\"\noutcome = \"complete\"\n";
    fails_with(
        &format!("expect = {{ status = \"complete\" }}\n{}", step.repeat(201)),
        &["1..=200 steps"],
    );
}

#[test]
fn scenario_reaches_the_same_stop_reasons_as_the_production_state_machine() {
    let template = fs::read_to_string("examples/dynamic-repair/workflow.toml").unwrap();
    let workflow: Workflow = toml::from_str(&template).unwrap();
    let mut state = State::new(&workflow, "base".into());
    let mut n = 0;
    let mut send = |state: &mut State, outcome: &str, route: Option<&str>| {
        n += 1;
        let id = format!("a{n}");
        state.start(id.clone()).unwrap();
        let gate = serde_json::to_value(state.gate).unwrap();
        let response: Response = serde_json::from_value(serde_json::json!({
            "action_id": id, "outcome": outcome, "report": "r", "route": route,
            "candidate_commit": (gate == "worker" && outcome == "complete").then(|| format!("c{n}")),
            "inspected_commit": (gate == "reviewer").then(|| state.candidate_commit.clone()),
        }))
        .unwrap();
        state.apply(&workflow, response).unwrap();
    };
    // The same actions as budget-exhausted.toml.
    for _ in 0..2 {
        send(&mut state, "complete", None);
        send(&mut state, "pass", Some("issues"));
        send(&mut state, "complete", None);
        send(&mut state, "pass", None);
    }
    assert_eq!(state.status, Status::Stopped);
    let reason = state.stop_reason.clone().unwrap();
    assert_eq!(state.stage_transitions, 3);
    let out = scenario("examples/scenarios/dynamic-repair/budget-exhausted.toml");
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(reason.contains("transition limit reached"), "{reason}");
}

#[test]
fn completing_worker_gets_a_simulated_checkpoint_unless_explicit() {
    let pass = |step: &str| {
        let temp = tempfile::tempdir().unwrap();
        let file = write_scenario(
            temp.path(),
            "s.toml",
            &format!("expect = {{ status = \"stopped\" }}\n[[steps]]\nstage = \"simulate\"\ngate = \"worker\"\n{step}\n"),
        );
        cli(&[Path::new("scenario"), &file])
    };
    // Raw complete without candidate_commit is checkpointed, as the controller does.
    let raw = pass(
        "raw = '{\"action_id\": \"$ACTION_ID\", \"outcome\": \"complete\", \"report\": \"r\"}'",
    );
    assert!(
        text(&raw.stderr).contains("ended before a terminal state"),
        "{}",
        text(&raw.stderr)
    );
    // An explicit empty candidate is not replaced.
    let explicit = pass("outcome = \"complete\"\ncandidate_commit = \"\"");
    assert!(
        text(&explicit.stderr).contains("candidate commit"),
        "{}",
        text(&explicit.stderr)
    );
}
