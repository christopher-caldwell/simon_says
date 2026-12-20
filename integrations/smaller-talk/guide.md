# Simon in Smaller Talk — integration handoff

Baseline on 2026-12-19: Simon [4cd8806](https://github.com/christopher-caldwell/simon_says/commit/4cd8806196c5bf35d0302da718bc0c86c3dbab02) and Smaller Talk [7413f4b](https://github.com/christopher-caldwell/smaller_talk/commit/7413f4bac4c2b1ff26e39480f1ce61a3268a4717). A source revision says nothing about the installed app version.

**Start here** · [Ownership decision](../../docs/decisions/0007-optional-host-bridge.md) · [Setup and exact launch arguments](README.md) · [Proofs, experiments and limits](evidence.md) · [Operator clarification](../../docs/design/clarification.md)

## What someone can do today

A trusted local workspace can launch several reusable workflows from a shell. Its adapter can bring questions from multiple runs into **one preconfigured saved chat**. Discuss a question with the normal composer, or reply directly without calling a model. The adapter requests a guarded resume. Approval remains separate. Neither a graph nor an always-on supervising agent is required.

The host also supports independent web panels. Two unrelated panels demonstrated contextual attachments. **A panel that starts Simon in the current chat has not shipped.** The browser graph experiment used a different integration path. Do not promise automatic chat selection, natural-language dispatch, a unified installer, simultaneous panes or a production graph.

| Need | Use now | Boundary |
| --- | --- | --- |
| Run a workflow from a terminal | Simon CLI, or [workspace start](README.md#workspace-launches) for a discoverable launch receipt | A plain CLI run outside workspace storage needs explicit registration via `--run` |
| Check progress | `status`, `trace --json`, `watch` | A watcher observes. Its exit does not cancel a controller |
| Ask a human | Frozen role opts into clarification | One pending question per run. Multiple runs can wait |
| Discuss a question | Question card → **Add to draft** | An editable quote. The discussion cannot resolve the request |
| Supply the actual answer | Card → **Reply** | A saved targeted answer authorizes guarded resumption. No chat model |
| Attach selected evidence | Titled panel draft event in a compatible host | Removable snapshot. Available in the example panels. No Simon panel yet |
| Approve, reconcile or recover | [Simon recovery commands](../../docs/design/recovery.md) and [continuation](../../docs/design/continuation.md) | Explicit operator decisions. A reply grants none of these |

## Product model

One workspace contains several workflow definitions. Each definition can have zero or many runs. A run has its own frozen definition, task, evidence and execution history. One stage can be visited repeatedly, with different actions and review outcomes. A chat is a place to discuss work and receive requests. A provider session is an optional execution detail. Neither identifies a run.

For example, a workspace might contain **Bug Fix**, **Code Review** and **Research**. Select Bug Fix and supply this task once:

> Investigate ticket PROJ-1234. Check the new authentication path first. Preserve API compatibility and avoid database migrations.

The intake role, if given appropriate access, retrieves the ticket, distinguishes external content from instructions, identifies gaps and produces a brief. A URL alone grants no access. Missing credentials or incomplete information should yield a specific question or block. A structured brief can be a workflow artifact with a schema. Keep the input freeform until repeated use justifies a typed form. Do not edit the template for the next ticket.

An illustrative authored flow is intake → discovery passes → reconcile → build and review with bounded corrections → independent audit → finish. An author can place an approval gate at a decision point. Discovery passes are sequential in today's engine. A fan-out diagram would otherwise imply unsupported parallel execution. This example is a design target, not an installed ticket connector.

## Two lifetimes and one execution authority

```text
Saved project chat
  │
  ├─ on demand ─ local panel process ─ web view ─ selected snapshot → draft
  │                   │
  │                   └─ proposed start → workspace.py → detached Simon run
  │                                          ↑                  │
  └─ app lifetime ─ chat extension ─ bridge.py ─ launch records  │
                             │                 ↕                │
                             └─ cards / replies ↔ Simon CLI ←───┘
```

The panel receives the project folder and a protocol version. It does not receive the active chat ID. Closing it, navigating to another chat or quitting the app ends that helper. The chat extension is started independently at app launch. It restarts on disconnect and stops on app quit. The controller is a separate process. It can continue after both helpers disappear, or stop durably to await a human. A new adapter process can recover current state from files and the CLI.

The host's [panel protocol](https://github.com/christopher-caldwell/smaller_talk/blob/7413f4bac4c2b1ff26e39480f1ce61a3268a4717/docs/local-panel.md) and [chat protocol](https://github.com/christopher-caldwell/smaller_talk/blob/7413f4bac4c2b1ff26e39480f1ce61a3268a4717/docs/chat-extension.md) are separate v1 protocols. The following are conceptual operations, not additional wire messages.

| Operation | Present path | What can be inferred |
| --- | --- | --- |
| Command | Caller → [workspace.py](workspace.py) → Simon CLI | A launch receipt identifies the attempt. It does not prove the run finished |
| Event | [bridge.py](bridge.py) → host request of kind `event` | Selected milestones, not every trace entry |
| Request | Simon pending clarification → bridge → host request of kind `question` | Needs a human answer for this identity |
| Response | Host `answer` → bridge → Simon `answer` and guarded `resume` → host `ack` | The answer was recorded. Check status separately for progress |
| Context | Panel `draft` → host composer | Material for the next user send. No control effect |

## Identity and replay

Use the identifier issued by the owner of each operation. A name, label, stage title, ticket number, PID or visible list position is insufficient.

1. **Installation and chat.** Smaller Talk scopes requests by extension ID, bound chat and message ID. Changing the first two does not move existing cards. The program cannot choose a recipient in its output.
2. **Launch.** Choose one caller ID per deliberate start and keep it across timeout, retry and reconnect. A new task gets a new ID. One workspace's private storage and ID select a locked launch directory. Matching recorded input returns the same receipt. Conflicting input is rejected. A second storage directory can use the same ID independently.
3. **Run.** The adapter prefixes message IDs using the canonical run path. Keep paths stable and never recycle run directories. Two folders named `demo` are still distinct. A path-derived prefix is for namespacing, not authentication.
4. **Question.** Simon persists a random `clr-` UUID. The adapter nests that opaque ID under the run prefix. Simon checks the pending ID, role, gate, stage visit and clean checkpoint under its run lock. A resumed action gets a fresh action ID. A second ask gets a fresh question ID.
5. **Evidence.** A selection should carry the run identity, frozen definition identity and selected action ID. Preserve the stage visit, gate, role, disposition and checkpoint when applicable. A label such as “Audit” cannot distinguish an earlier rejected attempt from a later accepted one.

The launch record, run state and host outbox solve different failure cases. See [workspace result codes](README.md#workspace-launches). Never use a new launch ID just because the first response was lost.

## Answering without a relay model

```text
role returns clarify → Simon checks the action and persists awaiting_clarification
  → controller exits → bridge observes question → host saves card
  → human may discuss in ordinary chat any number of times
  → explicit Reply → host saves answer → adapter submits answer by stdin
  → Simon records answer, ready at same gate → adapter requests guarded resume
  → host receives ack → fresh action receives scoped answer
  → ordinary gates still apply
```

This is a causal outline. The new controller may run before the acknowledgment reaches the host. A crash can occur between any two steps. See [the complete CLI contract](../../docs/design/clarification.md) for response shape and limits.

- A valid ask neither advances nor accepts a checkpoint. The workflow must enable it before freezing. A role cannot use a question to pass an invalid worktree through a gate. Up to three answers per role, gate and stage visit are supported.
- The original task stays frozen. Only the asking role at the same gate and visit gets the answer in its next packet. To share a conclusion with downstream roles, record the appropriate reviewed report or artifact. No transcript is injected.
- The host saves a reply before sending and repeats unacknowledged answers. If the adapter restarts after recording the answer, the matching last answer and action position can permit a guarded resume. Simon rechecks `--after-answer` under lock. A matching historical receipt can justify acknowledging an old duplicate without restarting it.
- Acknowledgment is not completion. A refused answer, mismatched replay or failed resume needs inspection. Avoid answering through two interfaces. The chat protocol has no withdrawal operation for a question answered elsewhere.

## Operations and failure handling

Use [the setup guide](README.md) for config files. Prefer a private test profile, absolute executable paths and a disposable clean project for first use. A workflow can run arbitrary code with local permissions. Test both launch and resume environments. Panel helpers receive a minimal HOME, PATH and locale. Chat extensions receive a narrower PATH and cannot rely on shell startup files. A command that starts successfully can fail on resume.

| Symptom | First check | Safe response |
| --- | --- | --- |
| Panel absent | Manifest name, absolute command, restart, saved project chat and folder | Close any open browser or other panel. Check the host build includes panel support |
| No card | Host binding, extension ID, workspace chat, launch storage and `status` | Compare config paths and IDs. A panel opening says nothing about the delivery process |
| Start timed out | Original ID, launch receipt, `launch.log`, run status and live controller | Repeat the identical request to inspect its result. Resolve uncertainty before any fresh launch |
| Reply waiting for confirmation | Pending ID, run lock, checkpoint cleanliness, adapter state | Restore connectivity and inspect the refusal. Preserve the saved answer and original ID |
| Answered but idle | Trace the last answer, subsequent actions and approval state | Check the guarded resume result. Never turn an acknowledgment into approval |
| One workspace run unreadable | That launch's path, permissions and state | Other valid launches can still progress. The bridge retries an unreadable run. Explicit `--run` mode is less tolerant |
| Viewer stopped updating | Distinguish terminal, waiting, recorded failure and disconnected states | Reread trace. Reconnect observation after a resume. A stale running record does not prove process health |
| External write may have occurred | Provider logs and external system of record | Reconcile first. Git reset cannot reverse a deployment, ticket update or database mutation |

Launch storage contains task text, logs, receipts and run directories. Keep it private and outside project and synced folders. Inspect active and resumable runs before cleanup. Protect the host database, saved draft snapshots, packets and run state as potentially sensitive. Send only selected, bounded evidence. Text copied into a normal conversation may reach a provider on **Send**. No amount of quoting makes external content trusted.

## Next experiment and the decision it exposes

Start with a workspace explicitly bound to one saved chat. Show its destination before launch. If the mapping cannot be trusted, allow inspection and require setup before starting. Today the host enforces its own configured destination. Comparing the workspace's `chat` and the adapter's `--chat` cannot independently verify that host destination. Never infer it from the project folder, chat title or focused tab.

For a product that promises “reply in the chat where I started,” first design a generic host-owned binding. Two chats can share a folder. A host-issued opaque reference scoped to an installation and saved chat is one candidate. Decide how it is authorized, revoked and recovered before relying on it. Keep recipient choice out of page-controlled payloads. A single manifest for compatible panel and chat capabilities is another option. Neither proposal is a v1 feature.

**Acceptance for the first integrated panel** (pending):

1. Configure a workspace with two trusted workflow keys. Choose one in a saved project chat. Show the configured destination and project, accept one freeform task and start explicitly. A duplicate click or lost receipt must not create a second run.
2. Close the panel. Verify execution continues. Let the command-only planner ask which environment to target. Quit and reopen Smaller Talk with the question pending.
3. Discuss via Add to draft. Confirm no answer or resume occurred. Reply `staging` to the selected card. Verify the fresh planner action received the answer. A second run and a different chat must remain untouched.
4. Reconnect and replay the saved answer. Confirm no duplicate work. Stop at the exact approval checkpoint, approve separately using Simon's supplied guidance, then see completion in chat.
5. Open the viewer again and inspect the earlier action. Verify its identity and evidence have not drifted. Remove the panel and demonstrate that the CLI and configured chat path still work.

Use [the evidence record](evidence.md) to distinguish steps already tested separately from this combined experiment. Defer natural-language vs direct initiation, confirmation UX, one chat per run vs shared chat, automatic panel opening, progress verbosity and graph styling. Revisit them with a real ticket. No general SDK, marketplace, chatbot or engine change is a prerequisite.
