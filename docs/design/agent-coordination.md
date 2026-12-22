# Agent coordination and fan-out

A parallel workflow can use the messaging helper on its own or let a coordinator divide a task into assignments. A message can clarify who owns a file. It cannot grant write scope, change a route or approve a candidate. Existing sequential workflows retain their CLI and trace contracts.

Live trials with Claude Haiku and GPT-6 Luna at low effort covered both same-provider pairs and both cross-provider directions. In each case a sender asked a peer for a unique code and the coordinator for an ownership decision. The delivered replies matched the questions and the accepted sender file contained the peer’s code. These trials used local authenticated CLIs with explicit tool permissions. Delivery in other configurations depends on the provider shell being able to run the helper.

Try the [offline demo](../../examples/fanout-offline/README.md) or the [live team brief](../../examples/team-brief/README.md). Callers can pass per-run settings as `{"simon_fanout":{"workers":2,"peers":true},"task":"…"}` in the run context. This overrides the project defaults for that run.

## Pieces

| Piece | Where | Role |
| --- | --- | --- |
| Group and ledger | `<run>/groups/<stage>-v<visit>/` (`group.json`, `mailbox/ledger.json`) | Outside every Git checkout. `group.json` is written once (run, stage visit, baseline, N, contact policy, plan and config digests, roster). The ledger is replaced atomically under a short lock never held across a provider call or run lock. |
| `simon-says coord` | helper for group members | `roster`, `send`, `ask`, `reply`, `read`, `wait`; `inspect --group-dir DIR` is read-only evidence. Identity comes from `SIMON_COORD_DIR`, `SIMON_COORD_MEMBER` and the action's own directory (attempt), not from message text. Bodies are read from stdin. |
| `simon-says fanout run --config fanout.toml` | command role of a parent stage | Plans, launches, supervises, collects. Reads `SIMON_PACKET`. |

The coordinator is a separate role (`coordinator` in the ledger), never counted among the N workers.

## Messaging in an existing parallel command

A command running under Simon can create an action-local channel with `simon-says coord init --roster roster.json`. Supply a JSON array of members, for example

```json
[
  {"id":"browser","purpose":"Inspect browser traces","owns":[],"result":"Timeline"},
  {"id":"orders","purpose":"Check duplicate orders","owns":[],"result":"Findings"}
]
```

Pass the returned `group_dir` as `SIMON_COORD_DIR` and each member ID as `SIMON_COORD_MEMBER` to its subprocess. The command owns scheduling, any write restrictions and any coordinator responses. Set the responding process’s member ID to `coordinator`. Add `--coordinator-only` at initialization to disable direct peer contact. The channel lives in the current action’s `coordination/` directory. Each new parent action gets a separate channel.

Workers can use the helper while editing. For example, the browser worker can run

```sh
printf '%s' 'Did both requests use the same order ID?' | simon-says coord ask --to orders --seconds 30
```

The orders worker calls `simon-says coord read` or `simon-says coord wait --seconds 30`, then supplies the question ID to `coord reply --to-exchange ID` with the answer on stdin. A targeted wait leaves unrelated messages unread.

## Configuring fan-out

See the [offline example](../../examples/fanout-offline/README.md). Pin the config, child template and supporting scripts in the parent’s `frozen_project_files`. Include the run input in the stage’s `protected_inputs`. Commit these files in the project before starting a run. Select a worker count and contact policy in `fanout-input.json`, for example `{"workers":3,"peers":false}`. Pass the task with `--context`. The count excludes the coordinator. Peer contact defaults to enabled.

The config names a frozen parent role in `coordinator`, the reusable `child_workflow`, and optionally a combined check in `verify` (an argv array). Defaults are `max_workers = 8`, `max_coordinator_calls = 24` for answers, `max_wait_seconds = 120`, `peer_timeout_seconds = 60`, `plan_attempts = 2`, `input = "fanout-input.json"` and `result_path = "fanout.json"`. A combined check should leave the checkout and index unchanged.

To use a model, define the named role in the parent workflow, for example

```toml
[roles.planner]
kind = "agent"
adapter = "codex"
profile = "planner.md"
timeout_seconds = 90
```

Use a profile describing the domain and division of responsibility. Simon supplies the planning or answering request and JSON contract. Codex and Claude use the existing native provider adapters. Each call is independent. Coordinator roles cannot pause for operator clarification or resume a Worker session. Commands receive JSON on stdin and return one JSON value. Planning returns an object with an `assignments` array of members like the roster above, each with at least one owned path. An answer is either `{"answer":"…"}` or `{"unresolved":"…"}`. Each call records its request, invocation and transport logs in the group’s `logs/<parent-action>/` directory.

Configure the worker separately in the child workflow. New groups use schema 2 and isolate writable message files in `mailbox/`. Existing schema 1 groups retain their original ledger location. For a Codex worker running in `children/<id>/worktree` with the workspace-write sandbox, the live example explicitly adds `--add-dir ../../../mailbox`. This permits changes to the shared messages only in addition to normal sandbox access. Never add the whole group as a writable directory. Claude’s tool policy in the example matches the bare `simon-says coord` command on PATH. Its shell must be able to invoke the Simon binary, inherit the coordination environment and access the group ledger under the chosen provider permissions. A parent `--agent-fixtures` file cannot script nested providers, so fan-out rejects it. Use the offline example to avoid external calls.

## Flow

1. **Plan.** The coordinator proposes assignments. Simon requires exactly N, valid distinct ids, bounded text, known fields only (an `argv` or route field is rejected), ASCII relative `owns` paths (exact files or `dir/`), no `.`/`..`/`.git`, no overlap between assignments or with protected inputs, the config, the child workflow, the input or result file. Ancestor/descendant, case and alias collisions are conflicts. Invalid plans get `plan_attempts` tries with the problems fed back, then the stage blocks before any worker starts. N is never silently reduced.
2. **Freeze.** `group.json` is created before any launch. Recovery reuses the plan for that visit and review cycle. A reviewer correction creates a fresh group with a `-correction-N` suffix, the reviewed candidate as its baseline and the reviewer feedback in its task. Recovery refuses a changed run, baseline, worker count, contact policy or configuration.
3. **Launch.** Each child is a normal Simon run of the frozen child workflow in its own worktree from the same baseline, with a per-child context (assignment, the others' boundaries, helper usage) and environment identifying its member. Existing children are reconciled by identity: complete or stopped stay as they are, `ready` ones are resumed, a live controller is waited on, and an uncertain `running`/`preparing` child blocks the stage with its path. Nothing uncertain is replayed.
4. **Supervise.** One loop polls every child (no fixed order) and serves questions: those addressed to the coordinator, and peer questions whose peer has finished or exceeded `peer_timeout_seconds` (escalation). Coordinator decisions are serialized and bounded by `max_coordinator_calls`; a failed call or exhausted budget produces an `unresolved` reply when ledger capacity allows. A worker’s own wait may expire first. Open questions are marked abandoned when the children end.
5. **Collect.** Only `complete` children whose snapshot matches the child workflow, whose baseline is the group baseline and whose commit descends from it are considered. The full diff (adds, deletes, both sides of renames, mode and type changes; symlinks and submodules refused) is checked against each member's `owns` and the reserved paths. Any violation or failure combines nothing. Accepted paths are combined in plan order, the result file is written, `verify` (if set) runs on the combined candidate, and the commit is returned as the Worker candidate. Simon's parent stage then applies its declared outputs, reviewer and route authority. A clean combine does not prove the parts fit together; use `verify` and review.

## Delivery and its limits

Delivery is pull-based: a worker sees a message only when it calls `read`, `wait` or `ask`. Notes are not pushed into a running model turn. A reply to `ask` or `wait --reply-to` arrives during the wait with the worker's process and uncommitted edits intact. A wait is capped by `max_wait_seconds`; on timeout it returns control with `status: timeout`, so set the child role's timeout above it. `recorded`, `delivered` (returned by a tool) and `answered` are separate dispositions; none proves the model used the content. Retrying a send with the same `--id` and body returns the prior record; a different body under that id is refused. A reply to an asker that has since started a new action is stored as `stale`, shown by `read --all`, and never delivered or auto-forwarded. Peer text is not given to the controller or independent reviewers by default.

Bounds: 8 KiB per body, 400 exchanges and 40 sends per member per group. `peers: false` rejects worker-to-worker sends (workers keep the coordinator; the coordinator may address anyone).

## Recovery and cancellation

- **Interrupted collection:** `reset --acknowledge-external-effects` then `resume` re-enters the same visit, reuses the frozen plan and finished children, and dispatches nothing new (tested).
- **Cancellation:** `cancel` on the parent action stops the parent's process group; the supervisor also asks each active child's controller to cancel when it sees the request. Provider process groups started by a child action can outlive the parent. Check each child with `status`/`trace`, and `reset` it only after confirming its processes exited. Completed child evidence and the ledger are retained, and Git reset does not undo external effects.
- **Groups outside Simon's control:** a different stage visit or a continuation is a new group; stale groups are retained as evidence and are not cleaned up automatically.
- The ledger is under the same-user trust boundary; file permissions and ids prevent mistakes, not hostile local processes. Worktrees share Git config and refs and do not isolate ports, services or databases.

## Delivery limits

Members read messages explicitly or wait for a correlated reply. The runtime does not interrupt a provider turn to deliver a message or automatically reassign work after a planning gap. Inspect a member with `simon-says trace GROUP/children/MEMBER`.
