# Optional Smaller Talk bridge

[Architecture and operator guide](guide.md) · [Experiment record](evidence.md) · [Ownership decision](../../docs/decisions/0007-optional-host-bridge.md)

Connect [a workspace of reusable workflows](#workspace-launches) or individual Simon runs to one existing chat. Use **Reply** to answer a pending question or **Add to draft** to discuss it in Smaller Talk. Only Reply can resume the workflow.

The adapter uses Python 3.9+ and the Simon CLI. Both applications work independently without it. No browser, model relay or network listener is required.

## Individual runs

Start a trusted workflow externally. For a provider-free trial, use the [clarification example](../../examples/clarification/README.md) in a clean Git project containing its files at the root. Leave the planner waiting for an answer.

Follow [Smaller Talk's local extension setup](https://github.com/christopher-caldwell/smaller_talk/blob/main/docs/chat-extension.md) to configure the extension. Use **Copy chat ID** in the chat menu and put this in the app data folder as `chat-extension.json`. Replace the paths and chat ID, then restart the app.

```json
{
  "id": "simon-local",
  "chat": "6f1d6c0e-0000-0000-0000-000000000000",
  "command": "/absolute/path/to/python3",
  "args": ["/absolute/path/to/integrations/smaller-talk/bridge.py",
           "--simon", "/absolute/path/to/simon-says",
           "--run", "Demo", "/absolute/path/to/run"]
}
```

Repeat `--run LABEL DIRECTORY` for more runs. Give each a distinct short label using ASCII letters, digits, dots, underscores or hyphens. Keep paths stable and use a fresh directory for each run. Only configure readable, trusted runs. A missing directory or failed status command interrupts this bridge until fixed. Remove the config and restart to disconnect. Already launched controllers continue independently.

**Replying authorizes execution to resume** with the recorded answer. The adapter polls every two seconds, forwards the reply over stdin and starts a guarded resume. An acknowledgment means Simon recorded the answer. Inspect Simon's status if execution fails or stalls. A replay can confirm an existing receipt without repeating work. Avoid answering the same request from another interface because the chat has no withdrawal operation.

Approval, recovery and initial launch stay in Simon. For the example, reply with `staging`, inspect the plan, then approve the exact checkpoint using Simon's trace guidance. Completion appears in the chat. Questions and answers are stored locally in both systems. The app starts extensions with a minimal environment and PATH of `/usr/bin:/bin`. Verify your workflow's tools and provider configuration are available before using automatic resume. The extension process runs with your user permissions.

Run the offline integration tests from the repository root after building Simon. Each creates temporary Git projects. The first checks restart, replay and separate approval with explicit `--run`; the second checks the workspace mode below. Both use command roles.

```sh
python3 integrations/smaller-talk/test_bridge.py target/debug/simon-says
python3 integrations/smaller-talk/test_workspace.py target/debug/simon-says
```

## Workspace launches

A workspace lets a caller (a future chat tool, an extension action or a shell) start trusted workflows through one deterministic operation, while a bridge configured once follows every run it starts. Nothing here interprets text: the task is passed unchanged to `simon-says run --context`, and the workflow, template and project come only from the config.

Create a workspace config readable and writable only by you (mode 0600, absolute paths). `chat` is the existing Smaller Talk chat ID you bound the extension to. `storage` is a private directory for run data. Keep it outside every project and outside iCloud-synced folders; it is created with mode 0700.

```json
{"schema": 1,
 "chat": "6f1d6c0e-0000-0000-0000-000000000000",
 "simon": "/absolute/path/to/simon-says",
 "storage": "/Users/you/Library/Application Support/simon-workspace/runs",
 "workflows": {"clarify": {"template": "/absolute/path/to/project/workflow.toml",
                            "project": "/absolute/path/to/project"}}}
```

Start a run. Each caller uses this operation and receives one JSON object on stdout.

```sh
printf '%s' "Free-form task text" | python3 integrations/smaller-talk/workspace.py start \
  --config /path/workspace.json --id my-unique-id --workflow clarify
```

Success (exit 0): `{"result":"started","replayed":false,"launch":…,"run_dir":…}`. Simon runs detached in its own session with no inherited pipes; its output goes to `launch.log` in the launch directory. Replaying the same ID with the same task, workflow and config returns the same run with `"replayed":true`. Racing callers and restarts serialize on a per-ID file lock, so exactly one Simon is started.

| Exit | `result` | Meaning |
|---|---|---|
| 2 | `invalid` | Bad ID, task (not UTF-8, blank, over 32 KiB), unknown workflow or config. Nothing was started. |
| 3 | `conflict` | The ID was used with a different task, workflow or config. Use a new ID. |
| 4 | `failed` | Simon exited before initializing the run. Repeats on replay. Fix the cause and use a **new** ID. |
| 4 | `uncertain` | A launch was recorded but its outcome is unknown (still starting, or a crash left no process record). Nothing is retried automatically. Retry the same command: it confirms from the run's own state. The same result is returned for an unreadable or inconsistent launch record or a missing run. Never delete the launch directory: inspect it, confirm no `simon-says run` process uses it, then use a new ID. |

Point the bridge at the workspace. Add `--workspace` and the same `--chat` to the extension args instead of `--run` (`--simon` is optional here; the config supplies it). Restart the app once.

Smaller Talk enforces the destination set in `chat-extension.json`. The protocol does not expose that chat ID to the bridge. `chat` in the workspace config and `--chat` are only a consistency check between two files you edit, which catches pointing the bridge at the wrong workspace. Launch records store `chat` and the bridge ignores records for a different one. Anyone who can edit either file can redirect events.

```json
"args": [".../bridge.py", "--workspace", "/path/workspace.json", "--chat", "6f1d6c0e-0000-0000-0000-000000000000"]
```

The bridge reads only the launch records in this workspace's `storage`, so it finds runs started before it launched, while it was offline or while it runs, with no restart or config edit. It never scans projects. The run’s canonical path distinguishes launches with the same caller ID in separate storage directories. Keep paths stable. Events: `Started workflow …` once Simon has created the run, each question, `Waiting for separate approval in Simon.`, and `Run complete.` or `Run stopped.`. Once a run is `complete` or `stopped` the bridge stops polling it until the bridge restarts. No marker is written, so every bridge start rebuilds each run's current state and re-emits it with the same message ID (a run that stopped and was recovered is followed again). Replies to old questions are still routed. A run whose status cannot be read is reported once and retried every 30 seconds without affecting others. `--run` still works alongside `--workspace`.

Replies keep the existing behavior: targeted by question ID, authorizing a guarded `resume` only. Nothing approves; approval, recovery and reset stay in Simon.

Limits:

- Local single-user trust. Anyone who can write the config or storage can launch or redirect runs. Run directories contain the task and answers.
- Changing the config does not alter existing runs; changing the configured template or project **path** for that ID causes a `conflict`. In-place edits do not change a frozen run.
- Events are replayed on every bridge start with the same message IDs, so a start or terminal event the app missed is not lost. Each start re-reads every registered launch once, so a very long history makes startup slower.
- Runs for one project share its Git repository; Simon rejects unsafe overlap itself.
- `start` waits up to 30 seconds (`--wait`) for the run to initialize and inherits the caller's environment. The app starts the bridge, and so its resumes, with only `PATH=/usr/bin:/bin`, so a workflow whose tools or provider credentials need more may start fine from your shell and fail on resume. Check the workflow under that environment first. Both Python 3.9+ and the Simon binary must be reachable by absolute path.
- Storage grows by one launch directory per run (task, run state, worktree). This tool never deletes them and reuses no ID; any cleanup is yours, after the run is finished and its evidence is no longer needed.
