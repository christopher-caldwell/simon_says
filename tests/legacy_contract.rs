//! Runs frozen by an earlier version keep their declared output and input checks.
#![cfg(target_os = "macos")]
use sha2::{Digest, Sha256};
use simon_says::controller;
use std::{fs, path::Path, process::Command};

fn git(repo: &Path, args: &[&str]) {
    let o = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
}
const WORKER: &str = r#"import json, os, pathlib, sys
p = json.loads(pathlib.Path(os.environ["SIMON_PACKET"]).read_text())
pathlib.Path("out.json").write_text(sys.argv[1])
if len(sys.argv) > 2:
    pathlib.Path("keep.txt").write_text("changed")
print(json.dumps({"action_id": p["action_id"], "outcome": "complete", "report": ""}))
"#;

/// Initialize a run, then replace its frozen authority with one declaring removed fields,
/// exactly as an earlier version would have frozen it.
fn legacy_run(args: &str, fields: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    fs::create_dir(&repo).unwrap();
    fs::write(repo.join("worker.py"), WORKER).unwrap();
    fs::write(repo.join("inst.md"), "Do it.\n").unwrap();
    fs::write(repo.join("keep.txt"), "original").unwrap();
    let template = format!(
        "schema_version = 1\nname = \"legacy\"\nstart = \"work\"\n[roles.w]\nkind = \"command\"\nargv = [\"python3\", \"worker.py\", {args}]\n[stages.work]\nworker = \"w\"\ninstructions = \"inst.md\"\non_pass = \"complete\"\n"
    );
    fs::write(repo.join("workflow.toml"), &template).unwrap();
    git(&repo, &["init", "-q"]);
    git(&repo, &["config", "user.name", "Test"]);
    git(&repo, &["config", "user.email", "test@example.invalid"]);
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "baseline"]);
    let run = tmp.path().join("run");
    controller::initialize(&repo.join("workflow.toml"), &repo, &run).unwrap();

    let read = |name: &str| -> serde_json::Value {
        serde_json::from_slice(&fs::read(run.join(name)).unwrap()).unwrap()
    };
    let mut snapshot = read("snapshot.json");
    // Runs frozen by an earlier version carry no contract marker.
    assert!(snapshot
        .as_object_mut()
        .unwrap()
        .remove("contract")
        .is_some());
    let legacy = format!("{template}{fields}");
    snapshot["template"] = legacy.clone().into();
    snapshot["files"]["out.schema.json"] = r#"{"type":"object","required":["ok"]}"#.into();
    let mut hash = Sha256::new();
    let files = snapshot["files"].as_object().unwrap().clone();
    for (name, content) in std::iter::once(("", legacy.as_str())).chain(
        files
            .iter()
            .map(|(name, content)| (name.as_str(), content.as_str().unwrap())),
    ) {
        for part in [name, content] {
            hash.update((part.len() as u64).to_be_bytes());
            hash.update(part.as_bytes());
        }
    }
    let digest = format!("{:x}", hash.finalize());
    snapshot["sha256"] = digest.clone().into();
    let mut record = read("state.json");
    record["snapshot_digest"] = digest.into();
    fs::write(run.join("snapshot.json"), snapshot.to_string()).unwrap();
    fs::write(run.join("state.json"), record.to_string()).unwrap();
    (tmp, run)
}

#[test]
fn frozen_output_schema_and_protected_inputs_are_still_enforced() {
    let fields = "inputs = [\"keep.txt\"]\nprotected_inputs = [\"keep.txt\"]\noutputs = [\"out.json\"]\noutput_schema = \"out.schema.json\"\n";
    let (_tmp, run) = legacy_run(r#""{\"ok\": 1}""#, fields);
    let done = controller::execute(&run).unwrap();
    assert_eq!(done.state.status, simon_says::routing::Status::Complete);

    for (args, expected) in [
        (r#""{}""#, "violates schema"),
        (
            r#""{\"ok\": 1}", "change""#,
            "protected stage input changed",
        ),
    ] {
        let (_tmp, run) = legacy_run(args, fields);
        let error = controller::execute(&run).unwrap_err();
        assert!(format!("{error:#}").contains(expected), "{error:#}");
        assert!(controller::status(&run)
            .unwrap()
            .state
            .last_transition
            .is_none());
    }
}
