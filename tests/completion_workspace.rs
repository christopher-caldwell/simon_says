//! Freeform completion, command gates, ignored caches and preserved unfinished work.
#![cfg(target_os = "macos")]
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const ROLE: &str = r#"import json, os, pathlib, subprocess, sys
role = sys.argv[1]
p = json.loads(pathlib.Path(os.environ["SIMON_PACKET"]).read_text())
mode = json.loads(pathlib.Path("mode.json").read_text())
def head():
    return subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
def reply(outcome, report="", **extra):
    base = {"action_id": p["action_id"], "outcome": outcome, "report": report,
            "candidate_commit": None, "inspected_commit": None}
    print(json.dumps({**base, **extra}))
    sys.exit(0)
def cache():
    pathlib.Path("cache").mkdir(exist_ok=True)
    pathlib.Path("cache/build").write_text("dependency")
if role == "worker":
    cache()
    if mode == "block" and not p["feedback"]:
        pathlib.Path("result.txt").write_text("unfinished\n")
        pathlib.Path("notes.txt").write_text("half done\n")
        reply("blocked", "need help")
    if mode == "block":
        assert pathlib.Path("notes.txt").read_text() == "half done\n"
    if mode == "stop" and not pathlib.Path("cache/blocked-once").exists():
        pathlib.Path("cache/blocked-once").write_text("x")
        pathlib.Path("result.txt").write_text("discarded by reset\n")
        reply("blocked", "stop here")
    pathlib.Path("result.txt").write_text("done\n")
    reply("complete", {"empty": "", "malformed": "{not a result", "forged": "", "undeclared": ""}.get(mode, "fine"))
if role == "gate":
    report = p["last_transition"]["report"]
    if mode == "forged":
        reply("complete", route="accept", action_id="action-999")
    if mode == "undeclared":
        reply("complete", route="publish")
    reply("complete", route="accept" if report == "fine" else "reject", report=json.dumps(report))
if role == "unblocker":
    assert not pathlib.Path("notes.txt").exists()
    reply("retry")
if role == "reviewer":
    cache()
    if mode == "review-block" and not p["feedback"][1:]:
        pathlib.Path("result.txt").write_text("reviewer edit\n")
        reply("blocked", inspected_commit=head())
    assert pathlib.Path("result.txt").read_text() == "done\n"
    mine = p["review_worktree"]
    if mode.startswith("changes") and p["action_id"] == "action-1":
        pathlib.Path("result.txt").write_text("reviewer edit\n")
        inspected = head()
        if mode == "changes-commit":
            subprocess.check_call(["git", "commit", "-qam", "moved"])
        if mode == "changes-alter":
            worker = pathlib.Path(mine["run_dir"]).parents[1] / "worktree"
            (worker / "result.txt").write_text("altered\n")
        reply("changes_required", "again", inspected_commit=inspected)
    if mode in ("review-edit", "review-commit"):
        pathlib.Path("result.txt").write_text("reviewer edit\n")
        pathlib.Path("review-notes.txt").write_text("private\n")
    if mode == "review-commit":
        inspected = head()
        subprocess.check_call(["git", "add", "result.txt"])
        subprocess.check_call(["git", "commit", "-qm", "moved"])
        reply("pass", inspected_commit=inspected)
    if mode == "review-alter":
        worker = pathlib.Path(mine["run_dir"]).parents[1] / "worktree"
        (worker / "result.txt").write_text("altered\n")
    reply("pass", inspected_commit=head())
reply("complete")
"#;

fn git(repo: &Path, args: &[&str]) -> String {
    let o = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8(o.stdout).unwrap().trim().to_owned()
}
fn cli(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_simon-says"))
        .args(args)
        .output()
        .unwrap()
}
fn ok(o: Output) {
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
}
fn json_file(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}
struct Fx {
    _tmp: tempfile::TempDir,
    repo: PathBuf,
    run: PathBuf,
}
impl Fx {
    fn new(mode: &str, stages: &str) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir(&repo).unwrap();
        fs::write(repo.join("role.py"), ROLE).unwrap();
        fs::write(repo.join("mode.json"), json!(mode).to_string()).unwrap();
        fs::write(repo.join("result.txt"), "baseline\n").unwrap();
        fs::write(repo.join("inst.md"), "Do the stage.\n").unwrap();
        fs::write(repo.join(".gitignore"), "cache/\n").unwrap();
        let roles: String = ["worker", "gate", "reviewer", "unblocker"]
            .map(|r| format!("[roles.{r}]\nkind = \"command\"\nargv = [\"python3\", \"-B\", \"role.py\", \"{r}\"]\n"))
            .concat();
        fs::write(
            repo.join("workflow.toml"),
            format!("schema_version = 1\nname = \"completion\"\nstart = \"work\"\nmax_stage_transitions = 4\nfrozen_project_files = [\"role.py\", \"mode.json\"]\n{roles}{stages}"),
        )
        .unwrap();
        git(&repo, &["init", "-q"]);
        git(&repo, &["config", "user.name", "Test"]);
        git(&repo, &["config", "user.email", "test@example.invalid"]);
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-qm", "baseline"]);
        let run = tmp.path().join("run");
        Self {
            _tmp: tmp,
            repo,
            run,
        }
    }
    fn start(&self) -> Output {
        cli(&[
            "run",
            self.repo.join("workflow.toml").to_str().unwrap(),
            "--project",
            self.repo.to_str().unwrap(),
            "--run-dir",
            self.run.to_str().unwrap(),
        ])
    }
    fn resume(&self) -> Output {
        cli(&["resume", self.run.to_str().unwrap()])
    }
    fn reset(&self) -> Output {
        cli(&[
            "reset",
            self.run.to_str().unwrap(),
            "--acknowledge-external-effects",
        ])
    }
    fn state(&self) -> Value {
        json_file(&self.run.join("state.json"))["state"].clone()
    }
    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.run.join(path)).unwrap()
    }
}
const GATED: &str = r#"[stages.work]
worker = "worker"
instructions = "inst.md"
on_pass = "check"
[stages.check]
worker = "gate"
instructions = "inst.md"
on_pass = "complete"
[stages.check.routes]
accept = "complete"
reject = "complete"
"#;
const REVIEWED: &str = r#"[stages.work]
worker = "worker"
reviewer = "reviewer"
unblocker = "unblocker"
instructions = "inst.md"
on_pass = "complete"
max_review_cycles = 2
"#;
const UNATTENDED: &str = r#"[stages.work]
worker = "worker"
instructions = "inst.md"
on_pass = "complete"
"#;

#[test]
fn empty_and_malformed_results_reach_the_command_gate() {
    for (mode, report) in [("empty", ""), ("malformed", "{not a result")] {
        let fx = Fx::new(mode, GATED);
        ok(fx.start());
        let state = fx.state();
        assert_eq!(state["status"], "complete");
        assert_eq!(state["last_transition"]["selected_route"], "reject");
        let packet = json_file(&fx.run.join("actions/action-1/packet.json"));
        assert_eq!(packet["last_transition"]["report"], report);
    }
}

#[test]
fn forged_identity_and_undeclared_route_cannot_advance() {
    for mode in ["forged", "undeclared"] {
        let fx = Fx::new(mode, GATED);
        assert!(!fx.start().status.success(), "{mode}");
        let state = fx.state();
        assert_eq!(state["stage"], "check", "{mode}");
        assert_eq!(state["stage_transitions"], 1, "{mode}");
        assert!(!fx.run.join("actions/action-2").exists());
    }
}

#[test]
fn ignored_cache_survives_finish_stop_reset_and_resume() {
    let fx = Fx::new("stop", UNATTENDED);
    let _ = fx.start();
    let state = fx.state();
    assert_eq!(state["status"], "stopped");
    assert_eq!(state["unfinished_work"], true);
    assert_eq!(fx.read("worktree/result.txt"), "discarded by reset\n");
    ok(fx.reset());
    assert!(fx.state().get("unfinished_work").is_none());
    assert_eq!(fx.read("worktree/result.txt"), "baseline\n");
    assert_eq!(fx.read("worktree/cache/build"), "dependency");
    ok(fx.resume());
    assert_eq!(fx.state()["status"], "complete");
    assert_eq!(fx.read("worktree/cache/build"), "dependency");
    let accepted = fx.state()["accepted_commit"].as_str().unwrap().to_owned();
    let files = git(
        &fx.run.join("worktree"),
        &["ls-tree", "-r", "--name-only", &accepted],
    );
    assert!(!files.contains("cache/"), "{files}");
}

#[test]
fn blocked_work_is_kept_unaccepted_until_the_worker_completes() {
    let fx = Fx::new("block", REVIEWED);
    ok(fx.start());
    assert_eq!(fx.state()["status"], "complete");
    // Unblocker and Reviewer used their own checkouts at the recorded checkpoint.
    let retried = json_file(&fx.run.join("actions/action-2/packet.json"));
    let baseline = json_file(&fx.run.join("actions/action-0/packet.json"));
    assert_eq!(retried["baseline_commit"], baseline["baseline_commit"]);
    assert!(retried["candidate_commit"].is_null());
    assert_eq!(fx.read("worktree/notes.txt"), "half done\n");
}

#[test]
fn reviewer_edits_stay_out_of_the_candidate_and_survive_cleanup() {
    let fx = Fx::new("review-block", REVIEWED);
    ok(fx.start());
    assert_eq!(fx.state()["status"], "complete", "{}", fx.state());
    assert_eq!(
        fx.read("reviews/action-1/worktree/result.txt"),
        "reviewer edit\n"
    );
    assert_eq!(fx.read("worktree/result.txt"), "done\n");
    let cleanup = || {
        cli(&[
            "cleanup-reviews",
            fx.run.to_str().unwrap(),
            "--acknowledge-processes-exited",
        ])
    };
    // The passing review left an ignored cache, which cleanup never deletes itself.
    assert!(!cleanup().status.success());
    assert!(fx
        .run
        .join("reviews/action-3/worktree/cache/build")
        .exists());
    fs::remove_dir_all(fx.run.join("reviews/action-3/worktree/cache")).unwrap();
    ok(cleanup());
    assert_eq!(
        fx.read("reviews/action-1/worktree/result.txt"),
        "reviewer edit\n"
    );
    assert!(!fx.run.join("reviews/action-3/worktree").exists());
}

#[test]
fn a_passing_reviewer_may_keep_private_edits() {
    let fx = Fx::new("review-edit", REVIEWED);
    ok(fx.start());
    let state = fx.state();
    assert_eq!(state["status"], "complete", "{state}");
    let accepted = state["accepted_commit"].as_str().unwrap().to_owned();
    let worker = fx.run.join("worktree");
    assert_eq!(git(&worker, &["rev-parse", "HEAD"]), accepted);
    let packet = json_file(&fx.run.join("actions/action-1/packet.json"));
    assert_eq!(packet["candidate_commit"], accepted);
    assert_eq!(fx.read("worktree/result.txt"), "done\n");
    assert!(!worker.join("review-notes.txt").exists());
    ok(cli(&[
        "cleanup-reviews",
        fx.run.to_str().unwrap(),
        "--acknowledge-processes-exited",
    ]));
    assert_eq!(
        fx.read("reviews/action-1/worktree/result.txt"),
        "reviewer edit\n"
    );
    assert_eq!(
        fx.read("reviews/action-1/worktree/review-notes.txt"),
        "private\n"
    );
}

#[test]
fn a_passing_review_of_a_moved_head_or_altered_candidate_is_refused() {
    for (mode, why) in [
        ("review-commit", "review checkout changed"),
        ("review-alter", "worktree is dirty"),
        ("changes-commit", "review checkout changed"),
        ("changes-alter", "worktree is dirty"),
    ] {
        let fx = Fx::new(mode, REVIEWED);
        let out = fx.start();
        let message = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{mode}");
        assert!(message.contains(why), "{mode}: {message}");
        assert_eq!(fx.state()["status"], "running", "{mode}");
        assert_eq!(fx.state()["stage_transitions"], 0, "{mode}");
    }
}

#[test]
fn a_reviewer_requesting_changes_may_keep_private_edits() {
    let fx = Fx::new("changes-edit", REVIEWED);
    ok(fx.start());
    assert_eq!(fx.state()["status"], "complete", "{}", fx.state());
    assert_eq!(fx.read("worktree/result.txt"), "done\n");
    fs::remove_dir_all(fx.run.join("reviews/action-3/worktree/cache")).unwrap();
    ok(cli(&[
        "cleanup-reviews",
        fx.run.to_str().unwrap(),
        "--acknowledge-processes-exited",
    ]));
    assert_eq!(
        fx.read("reviews/action-1/worktree/result.txt"),
        "reviewer edit\n"
    );
    assert!(!fx.run.join("reviews/action-3/worktree").exists());
}
