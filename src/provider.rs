//! Native provider and deterministic command subprocess adapter.
//!
//! Adapted from Orchestrate's `crates/core/src/provider.rs` and Build adapter.
//! The caller must persist the complete plan and mark the action running before
//! invoking it, and must not replay an uncertain result automatically.
use crate::{routing::Gate, Role};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InvocationPlan {
    pub program: String,
    /// Does not include `program`; arguments are passed directly, never through a shell.
    pub argv: Vec<String>,
    /// The exact provider prompt, durably recorded in the invocation before launch.
    /// Native adapters receive it via a regular file on stdin, avoiding argv limits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stdin_prompt: Option<String>,
    pub cwd: PathBuf,
    pub packet_path: PathBuf,
    pub adapter: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// The exact previously observed Codex session, when a same-stage Worker
    /// correction opted in to continuation. Never inferred from --last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_in: Option<String>,
    #[serde(default = "default_timeout")]
    pub timeout_seconds: u64,
    #[serde(default)]
    pub scratch: Option<PathBuf>,
    /// Exact workflow-authored environment paths, resolved under this action's scratch.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, PathBuf>,
    /// Set when frozen `--agent-fixtures` replace this native agent role. The adapter is then
    /// `fixture`; nothing is launched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixture: Option<crate::fixtures::FixtureCall>,
}

fn default_timeout() -> u64 {
    1800
}

// Provider event streams can contain tool output. Bound each durable log so a
// runaway action cannot make the controller allocate an unbounded response.
const MAX_ACTION_LOG_BYTES: u64 = 64 * 1024 * 1024;

fn check_log_sizes(stdout: &Path, stderr: &Path) -> Result<()> {
    for path in [stdout, stderr] {
        ensure!(
            fs::metadata(path)?.len() <= MAX_ACTION_LOG_BYTES,
            "action log {} exceeded the 64 MiB limit; action is uncertain",
            path.display()
        );
    }
    Ok(())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InvocationOutcome {
    pub success: bool,
    pub exit_code: Option<i32>,
    pub response: Option<String>,
    pub session_id: Option<String>,
}

/// Recheck a durable successful outcome against its original captured stream.
/// This is used only for explicit recovery; it never invokes the provider.
pub(crate) fn validate_recorded_outcome(
    plan: &InvocationPlan,
    stdout: &str,
    outcome: &InvocationOutcome,
) -> Result<()> {
    ensure!(
        outcome.success && outcome.exit_code == Some(0),
        "recorded provider outcome did not succeed"
    );
    let (response, session) = if plan.adapter == "command" || plan.adapter == "fixture" {
        (Some(stdout.to_owned()), None)
    } else {
        ensure!(
            native_valid_framing(stdout, &plan.adapter),
            "recorded native output has malformed framing"
        );
        ensure!(
            !native_terminal_failure(stdout, &plan.adapter)
                && native_terminal_success(stdout, &plan.adapter),
            "recorded native output lacks a successful completed turn"
        );
        (
            extract_native_text(stdout, &plan.adapter),
            extract_response(stdout).1,
        )
    };
    ensure!(
        response.is_some() && response == outcome.response && session == outcome.session_id,
        "recorded outcome differs from captured provider output"
    );
    if let (Some(expected), Some(observed)) = (&plan.session_in, &session) {
        ensure!(
            expected == observed,
            "recorded resumed session differs from observed session"
        );
    }
    Ok(())
}

/// Adapter-controlled flags cannot be replaced through the template's native arguments.
pub fn validate_native_args(adapter: &str, args: &[String]) -> Result<()> {
    let owned: &[&str] = match adapter {
        "codex" => &[
            "exec",
            "resume",
            "--json",
            "-C",
            "--cd",
            "--model",
            "-m",
            "-c",
            "--config",
            "--",
            // Session selection and checkout identity are controller-owned.
            "--last",
            "--all",
            "--worktree",
        ],
        "claude" => &[
            "--",
            "--print",
            "-p",
            "--verbose",
            "--output-format",
            "--resume",
            "--model",
            "--effort",
        ],
        _ => bail!("unsupported provider adapter {adapter:?}"),
    };
    for arg in args {
        ensure!(!arg.is_empty(), "native arguments cannot be empty");
        let flag = arg.split_once('=').map_or(arg.as_str(), |(flag, _)| flag);
        ensure!(
            !owned.contains(&flag),
            "native argument {arg:?} collides with adapter-owned invocation flags"
        );
        if adapter == "codex" {
            ensure!(
                !flag.starts_with("-C") && !flag.starts_with("-c") && !flag.starts_with("-m"),
                "native argument {arg:?} collides with adapter-owned invocation flags"
            );
        }
    }
    Ok(())
}

/// Creates the exact argv/environment receipt. The caller should write it durably
/// before launching and include the prompt and packet in durable action records.
pub fn prepare(
    role: &Role,
    gate: Gate,
    prompt: &str,
    cwd: &Path,
    packet_path: &Path,
) -> Result<InvocationPlan> {
    prepare_with_session(role, gate, prompt, cwd, packet_path, None)
}

/// Prepare an explicitly opted-in, same-stage Codex Worker continuation.
/// The caller owns session scope and must never recover a handle after restart.
pub fn prepare_with_session(
    role: &Role,
    gate: Gate,
    prompt: &str,
    cwd: &Path,
    packet_path: &Path,
    session_in: Option<&str>,
) -> Result<InvocationPlan> {
    crate::validate_scratch_env(&role.scratch_env)?;
    if role.resume_worker_session {
        ensure!(
            role.kind == "agent" && role.adapter.as_deref() == Some("codex"),
            "resume_worker_session currently requires a Codex agent"
        );
        ensure!(
            !role.args.iter().any(
                |arg| arg.split_once('=').map_or(arg.as_str(), |(flag, _)| flag) == "--ephemeral"
            ),
            "resume_worker_session is incompatible with --ephemeral"
        );
    }
    if let Some(id) = session_in {
        ensure!(
            gate == Gate::Worker && role.kind == "agent",
            "session continuation is permitted only for agent Workers"
        );
        ensure!(
            canonical_session(id),
            "session identity must be a canonical UUID"
        );
    }
    ensure!(
        (1..=86400).contains(&role.timeout_seconds.unwrap_or_else(default_timeout)),
        "timeout_seconds must be 1..=86400"
    );
    if role.kind == "agent" {
        ensure!(
            prompt.len() <= 4 * 1024 * 1024,
            "native-provider prompt exceeds the 4 MiB limit"
        );
    }
    let cwd = cwd
        .canonicalize()
        .with_context(|| format!("canonicalize invocation cwd {}", cwd.display()))?;
    ensure!(cwd.is_dir(), "invocation cwd is not a directory");
    ensure!(packet_path.is_absolute(), "packet path must be absolute");
    let (program, argv, adapter) = match role.kind.as_str() {
        "command" => {
            ensure!(
                !role.argv.is_empty() && !role.argv[0].is_empty(),
                "empty command argv"
            );
            (
                role.argv[0].clone(),
                role.argv[1..].to_vec(),
                "command".to_string(),
            )
        }
        "agent" => {
            let adapter = role.adapter.as_deref().context("agent adapter missing")?;
            validate_native_args(adapter, &role.args)?;
            let mut argv = Vec::new();
            let program = match adapter {
                "codex" => {
                    argv.extend([
                        "exec".into(),
                        "--json".into(),
                        "-C".into(),
                        cwd.to_string_lossy().into_owned(),
                    ]);
                    if let Some(id) = session_in {
                        argv.extend(["resume".into(), id.to_owned()]);
                    }
                    if let Some(model) = &role.model {
                        argv.extend(["--model".into(), model.clone()]);
                    }
                    if let Some(effort) = &role.effort {
                        ensure!(
                            matches!(
                                effort.as_str(),
                                "none"
                                    | "minimal"
                                    | "low"
                                    | "medium"
                                    | "high"
                                    | "xhigh"
                                    | "max"
                                    | "ultra"
                            ),
                            "unsupported Codex effort {effort:?}"
                        );
                        argv.extend(["-c".into(), format!("model_reasoning_effort=\"{effort}\"")]);
                    }
                    argv.extend(role.args.iter().cloned());
                    // Native Codex `exec -` reads the authoritative prompt from stdin.
                    argv.push("-".into());
                    "codex"
                }
                "claude" => {
                    argv.extend([
                        "-p".into(),
                        "--verbose".into(),
                        "--output-format".into(),
                        "stream-json".into(),
                    ]);
                    if let Some(id) = session_in {
                        argv.extend(["--resume".into(), id.to_owned()]);
                    }
                    if let Some(model) = &role.model {
                        argv.extend(["--model".into(), model.clone()]);
                    }
                    if let Some(effort) = &role.effort {
                        ensure!(
                            matches!(
                                effort.as_str(),
                                "low" | "medium" | "high" | "xhigh" | "max" | "ultracode"
                            ),
                            "unsupported Claude effort {effort:?}"
                        );
                        argv.extend(["--effort".into(), effort.clone()]);
                    }
                    argv.extend(role.args.iter().cloned());
                    // As in Orchestrate, retain `--` so variadic native args cannot
                    // consume a positional prompt; Claude reads stdin when omitted.
                    argv.push("--".into());
                    "claude"
                }
                _ => bail!("unsupported provider adapter {adapter:?}"),
            };
            (program.to_owned(), argv, adapter.to_owned())
        }
        other => bail!("unsupported role kind {other:?}"),
    };
    Ok(InvocationPlan {
        program,
        argv,
        stdin_prompt: (role.kind == "agent").then(|| prompt.to_owned()),
        cwd,
        packet_path: packet_path.to_owned(),
        adapter,
        model: role.model.clone(),
        effort: role.effort.clone(),
        session_in: session_in.map(str::to_owned),
        timeout_seconds: role.timeout_seconds.unwrap_or_else(default_timeout),
        scratch: None,
        env: BTreeMap::new(),
        fixture: None,
    })
}

/// Resolve author-declared paths under an already reserved action scratch directory.
/// Existing components are accepted only if they are real directories, never symlinks.
pub fn scratch_environment(role: &Role, scratch: &Path) -> Result<BTreeMap<String, PathBuf>> {
    crate::validate_scratch_env(&role.scratch_env)?;
    let meta = fs::symlink_metadata(scratch).context("inspect action scratch")?;
    ensure!(
        meta.is_dir() && !meta.file_type().is_symlink(),
        "unsafe action scratch"
    );
    let root = scratch
        .canonicalize()
        .context("canonicalize action scratch")?;
    let mut out = BTreeMap::new();
    for (name, relative) in &role.scratch_env {
        let mut current = root.clone();
        for part in Path::new(relative).components() {
            current.push(part.as_os_str());
            match fs::create_dir(&current) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error).context("create action scratch subdirectory"),
            }
            let metadata =
                fs::symlink_metadata(&current).context("inspect action scratch subdirectory")?;
            ensure!(
                metadata.is_dir() && !metadata.file_type().is_symlink(),
                "scratch_env path is not a real directory"
            );
        }
        ensure!(
            current.canonicalize()?.starts_with(&root),
            "scratch_env escaped action scratch"
        );
        out.insert(name.clone(), current);
    }
    Ok(out)
}

fn validate_invocation_env(plan: &InvocationPlan) -> Result<()> {
    if plan.env.is_empty() {
        return Ok(());
    }
    let scratch = plan
        .scratch
        .as_ref()
        .context("scratch_env requires action scratch")?;
    let meta = fs::symlink_metadata(scratch).context("inspect invocation scratch")?;
    ensure!(
        meta.is_dir() && !meta.file_type().is_symlink(),
        "unsafe invocation scratch"
    );
    let root = scratch.canonicalize()?;
    let mut relative = BTreeMap::new();
    for (name, target) in &plan.env {
        let suffix = target
            .strip_prefix(&root)
            .context("scratch_env target is outside action scratch")?;
        relative.insert(
            name.clone(),
            suffix
                .to_str()
                .context("scratch_env target is not UTF-8")?
                .to_owned(),
        );
        let mut current = root.clone();
        for part in suffix.components() {
            current.push(part.as_os_str());
            let metadata = fs::symlink_metadata(&current)
                .context("inspect invocation scratch subdirectory")?;
            ensure!(
                metadata.is_dir() && !metadata.file_type().is_symlink(),
                "scratch_env target is not a real directory"
            );
        }
        ensure!(
            target.canonicalize()?.starts_with(&root),
            "scratch_env target escapes action scratch"
        );
    }
    crate::validate_scratch_env(&relative)
}

const CLAUDE_WORKER_SANDBOX_SETTINGS: &str = r#"{"sandbox":{"enabled":true,"autoAllowBashIfSandboxed":true,"allowUnsandboxedCommands":false,"failIfUnavailable":true}}"#;
fn has_claude_permission_policy(args: &[String]) -> bool {
    args.iter().any(|arg| {
        matches!(
            arg.split_once('=').map_or(arg.as_str(), |(flag, _)| flag),
            "--permission-mode"
                | "--allowedTools"
                | "--allowed-tools"
                | "--dangerously-skip-permissions"
                | "--allow-dangerously-skip-permissions"
                | "--permission-prompts"
                | "--permission-prompt-tool"
                | "--settings"
                | "--setting-sources"
        )
    })
}

/// Recognize, but never launch, the former implicit Claude Worker configuration
/// when reconciling an already recorded action.
pub(crate) fn legacy_claude_worker_plan(
    role: &Role,
    plan: &InvocationPlan,
) -> Option<InvocationPlan> {
    if role.kind != "agent"
        || role.adapter.as_deref() != Some("claude")
        || has_claude_permission_policy(&role.args)
    {
        return None;
    }
    let insertion = plan.argv.len().checked_sub(role.args.len() + 1)?;
    let mut legacy = plan.clone();
    legacy.argv.splice(
        insertion..insertion,
        [
            "--permission-mode",
            "acceptEdits",
            "--permission-prompts",
            "none",
            "--settings",
            CLAUDE_WORKER_SANDBOX_SETTINGS,
        ]
        .into_iter()
        .map(str::to_owned),
    );
    Some(legacy)
}

/// Execute a prepared plan. The command receives SIMON_PACKET as an absolute
/// path. Transport logs are exclusively created to prevent accidental reuse.
/// A crash or error is uncertain; this function does not retry or clean up.
pub fn invoke(plan: &InvocationPlan, action_dir: &Path) -> Result<InvocationOutcome> {
    invoke_cancellable(plan, action_dir, None)
}

/// Durable operator request to stop one specific action, written by `simon-says cancel`
/// into that action's directory. Only the controller that owns the child acts on it.
pub const CANCEL_REQUEST: &str = "cancel-request.json";

/// Identity a cancellation request must carry to apply to this action.
pub struct CancelWatch {
    pub path: PathBuf,
    pub run_id: String,
    pub action_id: String,
    pub snapshot_digest: String,
}
impl CancelWatch {
    /// True only for a complete request bound to this run, action and workflow.
    /// A partial, unreadable or mismatched file is ignored (the trace reports it).
    pub fn requested(&self) -> bool {
        read_cancel_request(&self.path).is_some_and(|r| {
            r["run_id"] == self.run_id
                && r["action_id"] == self.action_id
                && r["snapshot_digest"] == self.snapshot_digest
        })
    }
}
pub fn read_cancel_request(path: &Path) -> Option<Value> {
    use std::io::Read;
    const LIMIT: u64 = 4096;
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() > LIMIT {
        return None;
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let mut bytes = Vec::new();
    options
        .open(path)
        .ok()?
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > LIMIT {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

/// A cancellation stopped (or tried to stop) the action. `confirmed` means the leader was
/// reaped and the process group was observed empty; it never claims descendants that left
/// the group or external effects were undone.
#[derive(Debug)]
pub struct Cancelled {
    pub confirmed: bool,
    pub launched: bool,
    pub detail: String,
}
impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.detail)
    }
}
impl std::error::Error for Cancelled {}

pub fn invoke_cancellable(
    plan: &InvocationPlan,
    action_dir: &Path,
    cancel: Option<&CancelWatch>,
) -> Result<InvocationOutcome> {
    validate_invocation_env(plan)?;
    if cancel.is_some_and(CancelWatch::requested) {
        return Err(Cancelled {
            confirmed: true,
            launched: false,
            detail: "cancellation was requested before the action process was launched".into(),
        }
        .into());
    }
    if let Some(call) = &plan.fixture {
        ensure!(plan.adapter == "fixture", "fixture plan has a live adapter");
        return crate::fixtures::serve(call, &plan.cwd, action_dir);
    }
    ensure!(
        plan.adapter != "fixture",
        "fixture adapter without a fixture"
    );
    let stdout_path = action_dir.join("stdout.txt");
    let stderr_path = action_dir.join("stderr.txt");
    let open = |path: &Path| {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .with_context(|| format!("create {}", path.display()))
    };
    let stdout = open(&stdout_path)?;
    let stderr = open(&stderr_path)?;
    // A seekable file avoids a blocking pipe writer and gives the provider a
    // durable, inspectable copy of the exact prompt. The serialized plan was
    // persisted before Running; a crash at any point is still uncertain.
    let stdin = if let Some(prompt) = &plan.stdin_prompt {
        use std::io::{Seek, Write};
        ensure!(
            prompt.len() <= 4 * 1024 * 1024,
            "native-provider prompt exceeds the 4 MiB limit"
        );
        let mut opts = OpenOptions::new();
        opts.read(true).write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let path = action_dir.join("prompt.txt");
        let mut file = opts
            .open(&path)
            .with_context(|| format!("create {}", path.display()))?;
        file.write_all(prompt.as_bytes())?;
        file.sync_all()?;
        file.rewind()?;
        Stdio::from(file)
    } else {
        Stdio::null()
    };
    let mut command = Command::new(&plan.program);
    command
        .args(&plan.argv)
        .current_dir(&plan.cwd)
        .env("SIMON_PACKET", &plan.packet_path)
        .stdin(stdin)
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::from(stderr));
    if let Some(scratch) = &plan.scratch {
        command.env("SIMON_SCRATCH", scratch);
    }
    command.envs(&plan.env);
    // Prevent inherited Git redirection from moving an action outside its checkout.
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_CONFIG",
        "GIT_CONFIG_COUNT",
        "GIT_NAMESPACE",
    ] {
        command.env_remove(key);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command
        .spawn()
        .with_context(|| format!("invoke {}", plan.program))?;
    // Receipt is diagnostic only: a crash can occur between spawn and this write,
    // and PIDs can be reused. It never authorizes an automatic replay or reset.
    let receipt_result = (|| -> Result<()> {
        use std::io::Write;
        let mut receipt = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(action_dir.join("process.json"))?;
        #[cfg(unix)]
        let process_group = Some(child.id());
        #[cfg(not(unix))]
        let process_group: Option<u32> = None;
        serde_json::to_writer_pretty(
            &mut receipt,
            &serde_json::json!({"pid": child.id(), "process_group": process_group}),
        )?;
        receipt.write_all(b"\n")?;
        receipt.sync_all()?;
        Ok(())
    })();
    if let Err(error) = receipt_result {
        let reaped = crate::git_process::terminate_unreaped(&mut child);
        return Err(error.context(format!("record action process; termination attempted (leader reaped: {reaped}); action and external effects remain uncertain")));
    }
    #[cfg(unix)]
    let group = child.id() as libc::pid_t;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(plan.timeout_seconds);
    let status = loop {
        if let Err(error) = check_log_sizes(&stdout_path, &stderr_path) {
            let reaped = crate::git_process::terminate_unreaped(&mut child);
            let message = format!("{error}; process-group termination attempted (leader reaped: {reaped}); processes and external effects remain uncertain");
            return Err(error.context(message));
        }
        if cancel.is_some_and(CancelWatch::requested) {
            // A fan-out supervisor must relay cancellation to child controllers before
            // its own group is killed. Each child provider has a separate process group.
            let mut reaped = false;
            if plan.adapter == "command"
                && plan.argv.first().is_some_and(|a| a == "fanout")
                && plan.argv.get(1).is_some_and(|a| a == "run")
            {
                let until = std::time::Instant::now() + std::time::Duration::from_secs(4);
                while std::time::Instant::now() < until {
                    if child.try_wait()?.is_some() {
                        reaped = true;
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
            }
            let reaped = reaped || crate::git_process::terminate_unreaped(&mut child);
            let _ = fs::File::open(&stdout_path).and_then(|f| f.sync_all());
            let _ = fs::File::open(&stderr_path).and_then(|f| f.sync_all());
            #[cfg(unix)]
            let group_empty = reaped && {
                let end = std::time::Instant::now() + std::time::Duration::from_secs(2);
                loop {
                    let rc = unsafe { libc::kill(-group, 0) };
                    if rc != 0
                        && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
                    {
                        break true;
                    }
                    if std::time::Instant::now() >= end {
                        break false;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            };
            #[cfg(not(unix))]
            let group_empty = false;
            let detail = if group_empty {
                "cancelled on operator request; the action's process group was terminated and observed empty. Descendants that left the group and external effects are not covered".to_owned()
            } else {
                format!("cancellation was requested; termination was attempted (leader reaped: {reaped}) but the process group could not be shown empty; processes and external effects remain uncertain")
            };
            return Err(Cancelled {
                confirmed: group_empty,
                launched: true,
                detail,
            }
            .into());
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(error) => {
                return Err(error).with_context(|| {
                    format!(
                        "wait for {}; processes and external effects remain uncertain",
                        plan.program
                    )
                });
            }
        }
        if std::time::Instant::now() >= deadline {
            // The direct child is still alive and unreaped, so its PID cannot be reused.
            // Stop the action's own process group, then retain Running/uncertain state.
            let reaped = crate::git_process::terminate_unreaped(&mut child);
            let _ = fs::File::open(&stdout_path).and_then(|f| f.sync_all());
            let _ = fs::File::open(&stderr_path).and_then(|f| f.sync_all());
            bail!("action timed out after {} seconds; process-group termination attempted (leader reaped: {reaped}); processes and external effects remain uncertain", plan.timeout_seconds);
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    #[cfg(unix)]
    {
        // A surviving same-group descendant may still mutate work after the parent exits.
        let grace = if plan.adapter == "command" { 2 } else { 20 };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(grace);
        loop {
            let rc = unsafe { libc::kill(-group, 0) };
            let error = std::io::Error::last_os_error();
            if rc != 0 && error.raw_os_error() == Some(libc::ESRCH) {
                break;
            }
            ensure!(
                std::time::Instant::now() < deadline,
                "action left processes running in its process group; action is uncertain"
            );
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
    if let Some(prompt) = &plan.stdin_prompt {
        let path = action_dir.join("prompt.txt");
        let meta = fs::symlink_metadata(&path)?;
        ensure!(
            meta.is_file() && !meta.file_type().is_symlink(),
            "provider prompt record changed type"
        );
        ensure!(
            meta.len() == prompt.len() as u64,
            "provider prompt record changed size"
        );
        use std::io::Read;
        let mut opts = OpenOptions::new();
        opts.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.custom_flags(libc::O_NOFOLLOW);
        }
        let mut bytes = Vec::with_capacity(prompt.len());
        opts.open(&path)?
            .take(prompt.len() as u64 + 1)
            .read_to_end(&mut bytes)?;
        ensure!(
            bytes == prompt.as_bytes(),
            "provider prompt record changed during execution"
        );
    }
    fs::File::open(&stdout_path)?.sync_all()?;
    fs::File::open(&stderr_path)?.sync_all()?;
    check_log_sizes(&stdout_path, &stderr_path)?;
    use std::io::Read;
    let mut bytes = Vec::new();
    fs::File::open(&stdout_path)
        .with_context(|| format!("read {}", stdout_path.display()))?
        .take(MAX_ACTION_LOG_BYTES + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= MAX_ACTION_LOG_BYTES,
        "action stdout exceeded the 64 MiB limit; action is uncertain"
    );
    let text = String::from_utf8(bytes).context("provider stdout is not UTF-8")?;
    if let Some(id) = &plan.session_in {
        if status.code().is_some_and(|code| code != 0)
            && session_missing(&plan.adapter, id, &text, &action_dir.join("stderr.txt"))
        {
            return Err(SessionUnavailable(format!(
                "{} reported that session {id} no longer exists",
                plan.adapter
            ))
            .into());
        }
    }
    if plan.adapter != "command" {
        ensure!(
            native_valid_framing(&text, &plan.adapter),
            "native provider returned malformed event framing; action and external effects remain uncertain"
        );
        ensure!(
            !native_terminal_failure(&text, &plan.adapter),
            "native provider reported terminal failure; action and external effects remain uncertain"
        );
        ensure!(
            native_terminal_success(&text, &plan.adapter),
            "native provider did not produce a complete, consistent successful turn (for example, an action may be unfinished); inspect the action log; execution remains uncertain"
        );
    }
    let (response, session_id) = if plan.adapter == "command" {
        (Some(text), None)
    } else {
        (
            extract_native_text(&text, &plan.adapter),
            extract_response(&text).1,
        )
    };
    Ok(InvocationOutcome {
        success: status.success(),
        exit_code: status.code(),
        response,
        session_id,
    })
}

pub(crate) fn canonical_session(id: &str) -> bool {
    uuid::Uuid::parse_str(id).is_ok_and(|parsed| parsed.to_string() == id)
}
/// A resume that the provider refused before running anything. This is the only resume
/// failure after which a fresh invocation is safe.
#[derive(Debug)]
pub struct SessionUnavailable(pub String);
impl std::fmt::Display for SessionUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for SessionUnavailable {}
/// Match exactly what each CLI reports for an unknown session (observed with codex-cli
/// 0.172.0 and Claude Code 2.1.355). Any other failure stays uncertain.
fn session_missing(adapter: &str, id: &str, stdout: &str, stderr: &Path) -> bool {
    match adapter {
        "codex" => {
            stdout.trim().is_empty()
                && fs::read_to_string(stderr)
                    .is_ok_and(|e| e.contains(&format!("no rollout found for thread id {id}")))
        }
        "claude" => serde_json::from_str::<Value>(stdout.trim()).is_ok_and(|v| {
            v["type"] == "result"
                && v["num_turns"] == 0
                && v["startup_failure_reason"] == "resume_target_not_found"
        }),
        _ => false,
    }
}

fn native_valid_framing(stdout: &str, adapter: &str) -> bool {
    if adapter == "claude"
        && serde_json::from_str::<Value>(stdout).is_ok_and(|value| value.is_object())
    {
        return true;
    }
    let mut count = 0usize;
    for line in stdout.lines().filter(|line| !line.trim().is_empty()) {
        count += 1;
        if !serde_json::from_str::<Value>(line).is_ok_and(|value| value.is_object()) {
            return false;
        }
    }
    count > 0
}

fn extract_native_text(stdout: &str, adapter: &str) -> Option<String> {
    let allowed = |value: &Value| match adapter {
        "codex" => {
            value.get("type").and_then(Value::as_str) == Some("item.completed")
                && value
                    .get("item")
                    .and_then(|v| v.get("type"))
                    .and_then(Value::as_str)
                    == Some("agent_message")
        }
        "claude" => {
            value.get("type").and_then(Value::as_str) == Some("result")
                && value.get("subtype").and_then(Value::as_str) == Some("success")
                && value.get("is_error").and_then(Value::as_bool) == Some(false)
        }
        _ => false,
    };
    let mut response = None;
    for value in stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
    {
        if adapter == "codex" && value.get("type").and_then(Value::as_str) == Some("turn.started") {
            response = None;
        }
        if allowed(&value) {
            response = final_text(&value);
        }
    }
    response
        .or_else(|| {
            serde_json::from_str::<Value>(stdout)
                .ok()
                .filter(allowed)
                .and_then(|v| final_text(&v))
        })
        .map(|text| {
            // Some native providers fence the entire JSON response despite the prompt.
            // Strip only the outer delimiter. The caller still parses one strict response.
            let trimmed = text.trim();
            let Some((header, rest)) = trimmed.split_once('\n') else {
                return text;
            };
            if matches!(header.trim_end(), "```json" | "```") {
                if let Some(body) = rest.strip_suffix("\n```") {
                    return body.trim().to_owned();
                }
            }
            text
        })
}

#[test]
fn native_json_fence_is_only_an_outer_delimiter() {
    for (text, expected) in [
        ("```json\n{}\n```", "{}"),
        ("```\r\n{}\r\n```", "{}"),
        ("before\n```json\n{}\n```", "before\n```json\n{}\n```"),
        ("```json\n{}\n``` after", "```json\n{}\n``` after"),
    ] {
        let event =
            serde_json::json!({"type":"result","subtype":"success","is_error":false,"result":text});
        assert_eq!(
            extract_native_text(&event.to_string(), "claude").as_deref(),
            Some(expected)
        );
    }
}

fn native_terminal_success(stdout: &str, adapter: &str) -> bool {
    let mut terminal = false;
    let mut completed_response = false;
    let mut turn_open = false;
    // Bound provider-controlled identities independently of the stdout cap.
    let mut pending_items = std::collections::HashSet::<String>::new();
    let mut handle = |value: &Value| {
        let kind = value.get("type").and_then(Value::as_str);
        match adapter {
            "codex" => match kind {
                Some("turn.started") => {
                    if turn_open {
                        return false;
                    }
                    terminal = false;
                    completed_response = false;
                    turn_open = true;
                }
                Some("item.started" | "item.updated" | "item.completed" | "thread.started")
                    if terminal =>
                {
                    return false
                }
                Some("item.started" | "item.updated" | "item.completed") => {
                    turn_open = true;
                    let item_id = value
                        .get("item")
                        .and_then(|item| item.get("id"))
                        .and_then(Value::as_str);
                    if kind == Some("item.started") {
                        let Some(id) = item_id.filter(|id| !id.is_empty() && id.len() <= 512)
                        else {
                            return false;
                        };
                        if pending_items.len() >= 4096 || !pending_items.insert(id.to_owned()) {
                            return false;
                        }
                    } else if kind == Some("item.updated") {
                        if !item_id.is_some_and(|id| pending_items.contains(id)) {
                            return false;
                        }
                    } else if kind == Some("item.completed") {
                        if let Some(id) = item_id {
                            pending_items.remove(id);
                        }
                    }
                    if kind == Some("item.completed")
                        && value
                            .get("item")
                            .and_then(|item| item.get("type"))
                            .and_then(Value::as_str)
                            == Some("agent_message")
                        && final_text(value).is_some()
                    {
                        completed_response = true;
                    }
                }
                Some("turn.completed") => {
                    if !turn_open || !completed_response || !pending_items.is_empty() {
                        return false;
                    }
                    terminal = true;
                    turn_open = false;
                }
                Some("error") if terminal => return false,
                Some("error") => completed_response = false,
                _ => {}
            },
            "claude" => {
                if terminal
                    && (matches!(kind, Some("assistant" | "user" | "stream_event" | "error"))
                        || (kind == Some("system")
                            && value.get("subtype").and_then(Value::as_str) == Some("init")))
                {
                    return false;
                }
                if kind == Some("result") {
                    terminal = value.get("subtype").and_then(Value::as_str) == Some("success")
                        && value.get("is_error").and_then(Value::as_bool) == Some(false)
                        && final_text(value).is_some();
                }
            }
            _ => return false,
        }
        true
    };
    let mut seen = false;
    for value in stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
    {
        seen = true;
        if !handle(&value) {
            return false;
        }
    }
    if !seen {
        if let Ok(value) = serde_json::from_str::<Value>(stdout) {
            if !handle(&value) {
                return false;
            }
        }
    }
    terminal
}

/// Process exit success alone cannot override an explicit failed native turn.
/// Only terminal events are considered: progress warnings may be recoverable.
fn native_terminal_failure(stdout: &str, adapter: &str) -> bool {
    fn failed(value: &Value, adapter: &str) -> bool {
        let kind = value.get("type").and_then(Value::as_str);
        match adapter {
            "codex" => kind == Some("turn.failed"),
            "claude" if kind == Some("result") => {
                value.get("is_error").and_then(Value::as_bool) != Some(false)
                    || value.get("subtype").and_then(Value::as_str) != Some("success")
            }
            _ => false,
        }
    }
    stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .any(|v| failed(&v, adapter))
        || serde_json::from_str::<Value>(stdout)
            .ok()
            .is_some_and(|v| failed(&v, adapter))
}

/// Extract the final native agent message from the transport event stream.
pub fn extract_response(stdout: &str) -> (Option<String>, Option<String>) {
    let mut response = None;
    let mut session = None;
    for line in stdout.lines() {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if session.is_none() {
            session = value
                .get("thread_id")
                .or_else(|| value.get("session_id"))
                .or_else(|| value.get("conversation_id"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
        }
        if let Some(text) = final_text(&value) {
            response = Some(text);
        }
    }
    if response.is_none() {
        if let Ok(value) = serde_json::from_str::<Value>(stdout) {
            response = final_text(&value);
            session = session.or_else(|| {
                value
                    .get("thread_id")
                    .or_else(|| value.get("session_id"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            });
        }
    }
    (response, session)
}
fn final_text(value: &Value) -> Option<String> {
    let event_type = value
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if matches!(
        event_type,
        "result" | "turn.completed" | "response.completed"
    ) {
        for key in ["result", "final_response", "text"] {
            if let Some(text) = value.get(key).and_then(Value::as_str) {
                return Some(text.to_owned());
            }
        }
    }
    if let Some(item) = value.get("item") {
        if item.get("type").and_then(Value::as_str) == Some("agent_message") {
            return content_text(item.get("content").or_else(|| item.get("text")));
        }
    }
    if let Some(message) = value.get("message") {
        if message.get("role").and_then(Value::as_str) == Some("assistant") {
            return content_text(message.get("content"));
        }
    }
    None
}
fn content_text(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(text) => Some(text.clone()),
        Value::Array(items) => {
            let parts = items
                .iter()
                .filter_map(|item| {
                    (item.get("type").and_then(Value::as_str) == Some("text"))
                        .then(|| item.get("text").and_then(Value::as_str))
                        .flatten()
                })
                .collect::<Vec<_>>();
            (!parts.is_empty()).then(|| parts.join("\n"))
        }
        _ => None,
    }
}

#[cfg(test)]
mod legacy_tests {
    use super::*;

    #[test]
    fn legacy_claude_plan_is_only_recognized_for_unconfigured_workers() {
        let dir = tempfile::tempdir().unwrap();
        let mut role: Role = toml::from_str("kind = 'agent'\nadapter = 'claude'\nprofile = 'profile.md'\nargs = ['--verbose-extra']\n").unwrap();
        let current = prepare(
            &role,
            Gate::Worker,
            "prompt",
            dir.path(),
            &dir.path().join("packet"),
        )
        .unwrap();
        assert!(!current.argv.iter().any(|arg| arg == "--settings"));
        let legacy = legacy_claude_worker_plan(&role, &current).unwrap();
        assert!(legacy
            .argv
            .windows(2)
            .any(|args| args == ["--settings", CLAUDE_WORKER_SANDBOX_SETTINGS]));
        assert_eq!(legacy.argv[legacy.argv.len() - 2], "--verbose-extra");
        role.args = vec!["--settings".into(), "{}".into()];
        assert!(legacy_claude_worker_plan(&role, &current).is_none());
    }
}
