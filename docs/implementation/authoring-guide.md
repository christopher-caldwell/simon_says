# Authoring a Simon workflow

**For the agent building a workflow.** Deliver runnable files in the user's project or workflow directory, outside the Simon engine. Start with one Worker. Add another stage when it needs a separate decision, a different tool or an independently checkable result. Use the installed `simon-says` CLI to check your work. Read through [Before handing it back](#before-handing-it-back), then use the [reference](#template-reference) only as needed. Follow the current CLI over proposed syntax in design documents.

## From a request to a workflow

1. **Check for an existing workflow.** A new question or dataset usually needs a fresh run with different inputs. Reuse the template and profiles. If they cannot express the task, explain the exact gap before changing them. Leave work assigned to a role for that role to do.
2. **Define success before writing TOML.** Inspect the actual files, CLI help and available providers. Identify the deliverable, what counts as evidence and which actions require human approval. Ask only about missing decisions that change the result, cost or authority to act.
3. **Trace the handoffs.** For each stage, name the role, what it reads, what it produces, who checks it and where success or failure leads. Walk every incoming path. A file produced on just one branch is missing on the other paths after the branches meet, so say what to do then.
4. **Write the files.** Use the [small example](#one-worker-from-start-to-finish) below or [choose a pattern](#choose-a-pattern). Replace the example's task, paths and tests together. Keep the same names in TOML, profiles, scripts and fixtures. Simon rejects unknown fields.
5. **Prove the behavior and hand it back.** Follow the [checks](#before-handing-it-back). Permission to author a workflow alone does not authorize paid runs, publishing, approvals or changes to external systems.

| Information | Where it belongs |
| --- | --- |
| Stable goal, roles, allowed transitions and limits | `workflow.toml`. Put top-level keys before the first TOML table. |
| Reusable responsibility, tools, write boundaries and evidence | An agent's `profile`. A command role uses `argv` and no profile. |
| What this stage must do, acceptance criteria and handling of missing evidence | Stage `instructions`. Name each gate's responsibilities when several share a stage. |
| This run's question and constraints | `--context task.txt`, available to every role as `run_context`. Keep secrets out of retained packets and provider prompts. |
| Source data or a durable result another stage needs | Tracked files in the Git project, named in the instructions. List files no role may change in `frozen_project_files`. |
| A short result only the next stage needs | Worker `report` → `last_transition.report`. Use a file for anything needed beyond the next handoff. |

**Three locations matter.** Resolve profiles and instructions relative to the template directory. Resolve project files and helpers from the project Git root in Simon's worktree. The run directory must be new, with an existing parent outside the checkout and its Git common directory. Inspect `RUN_DIR/worktree` and verify the files against the accepted commit. The original checkout stays in place.

## One Worker from start to finish

Suppose the user asks for a reusable workflow that turns a facts file into a one-line announcement for a chosen audience. The audience varies by run. The source must remain unchanged. A stage's **artifact** is the announcement. Its **response** tells Simon what happened.

This complete shell example uses an installed `simon-says`, Git and Python 3. It creates a temporary project and uses a scripted Worker. It makes no model calls. The three reusable files are `workflow.toml`, `writer.md` and `announce.md`. The template and test files live beside the project so that the Worker sees only its source data in Git.

```sh
(
  set -eu
  demo=$(mktemp -d /tmp/simon-author.XXXXXXXX)
  echo "Demo directory: $demo"
  cd "$demo"
  cat > workflow.toml <<'TOML'
schema_version = 1
name = "announcement"
purpose = "Write a factual notice for the requested audience."
start = "announce"
frozen_project_files = ["facts.txt"]

[roles.writer]
kind = "agent"
adapter = "codex"
profile = "writer.md"

[stages.announce]
worker = "writer"
instructions = "announce.md"
on_pass = "complete"
TOML

  cat > writer.md <<'PROFILE'
You write short public notices. Use only the supplied facts. Edit only notice.txt.
Report which source supports the notice. Follow the action packet's response format.
PROFILE
  cat > announce.md <<'STAGE'
Read facts.txt and the audience in run_context. If the place or opening time
is missing, return blocked before editing. Otherwise write one sentence in
notice.txt naming the place, opening time and audience. Check each detail
against the inputs before returning complete.
STAGE

  git init -q project
  git -C project config user.name "Workflow demo"
  git -C project config user.email "demo@example.invalid"
  printf '%s\n' 'The library opens at 9 AM.' > project/facts.txt
  git -C project add facts.txt
  git -C project -c commit.gpgsign=false commit -qm 'Add sample facts'
  printf '%s\n' 'Audience: volunteers' > task.txt

  cat > blocked.toml <<'TOML'
schema_version = 1
name = "missing facts stop the workflow"
workflow = "workflow.toml"
expect = { status = "stopped", reason = "no unblocker configured" }

[[steps]]
stage = "announce"
gate = "worker"
outcome = "blocked"
then = { checkpoint = "unchanged" }
TOML
  cat > fixtures.json <<'JSON'
{"schema_version":1,"responses":[
  {"stage":"announce","gate":"worker","role":"writer","outcome":"complete",
   "report":"Checked the opening time in facts.txt.",
   "writes":{"notice.txt":"Volunteers, the library opens at 9 AM.\n"}}
]}
JSON

  simon-says validate workflow.toml --report
  simon-says scenario blocked.toml
  simon-says run "$demo/workflow.toml" --project "$demo/project" \
    --run-dir "$demo/run" --context "$demo/task.txt" --agent-fixtures "$demo/fixtures.json"
  simon-says trace "$demo/run" --json > trace.json
  python3 - <<'PY'
import json
from pathlib import Path
trace = json.loads(Path("trace.json").read_text())
assert trace["state"]["status"] == "complete"
assert trace["agent_fixtures"]["served"] == 1
assert Path("run/worktree/notice.txt").read_text() == "Volunteers, the library opens at 9 AM.\n"
print("Scripted Worker completed and the notice matches.")
PY
)
```

The scenario forces a block and checks the stop. The fixture supplies the answer and exercises Git handling. Neither proves the model notices a missing time or writes a good announcement. To test that judgment with authorization, use new runs without `--agent-fixtures`, once with complete facts and once with the time omitted. Change the input commit and context, keeping the workflow files identical.

## Choose a pattern

| Need | Smallest useful mechanism | Working source |
| --- | --- | --- |
| Run an installed tool | A command Worker reads `SIMON_PACKET`, executes the tool and emits [one response](#action-responses). Freeze helpers that control acceptance. | [Data report](../../examples/data-report/workflow.toml) |
| Choose between two outcomes | Declare route labels and a transition limit. Return the label, even when its destination equals `on_pass`. | [Direct handoff](../../examples/report-handoff/workflow.toml) |
| Require independent judgment | Give the Reviewer a concrete rejection condition and an evidence source independent of the Worker's claims. Use `changes_required` for a correctable candidate. | [Correction and acceptance](../../examples/agent-fixtures/workflow.toml) |
| Preserve a value from this run | Have a command Reviewer compare the candidate field with `run_context` using the workflow’s comparison rule. | [Role handoff](../../examples/role-handoff/README.md) |
| Check a structured handoff | Name the file in the instructions and check its shape with a command gate that selects a declared route. | [Data dispatch](../../examples/data-dispatch/workflow.toml) |
| Ask the user or wait for sign-off | Use [clarification](../design/clarification.md) for missing facts before edits. Put approval on the reviewed stage **before** a consequential action. Approval occurs after that stage's work. | [Question and approval](../../examples/clarification/workflow.toml) |
| Several independent opinions on one question | Declare [participants](#independent-participants) and reconcile their reports in the next stage. | [Offline investigations](../../examples/investigations/README.md) |
| Split independent work | Use [fan-out](../design/agent-coordination.md) through a command role with disjoint ownership and a check of the combined result. | [Offline fan-out](../../examples/fanout-offline/README.md) |
| Reuse an earlier accepted artifact | Check the [continuation contract](../design/continuation.md) and preview the parent checkpoint before creating a successor. | [Continuation rules](#continue-from-a-parent-run) |

### Write instructions a second agent can follow

Assume a fresh session with no access to the authoring chat. Name the files to read, permitted edits, evidence to return and what to do when evidence is missing. Keep routing in TOML. Simon supplies the action ID and response protocol at runtime.

For example, if the announcement needed independent review, “check quality” would leave the Reviewer guessing. Give it a falsifiable rule instead.

> Compare the place and time in `notice.txt` to `facts.txt` and the audience to `run_context`. Pass only if all three match, the notice is one sentence and it adds no unsupported facts. For a mismatch, return `changes_required` with the observed value, the source value and where to fix it. If the source itself is ambiguous, return `blocked` and identify the conflict. Leave the checkout unchanged.

When an exact value matters, define how to extract and compare it. Simon freezes `run_context` as text. The workflow decides whether spelling, case or whitespace matter. The [role-handoff Reviewer](../../examples/role-handoff/role_action.py) compares the question in `investigation.json` with the entire context after trimming surrounding whitespace. The Worker can send a short report naming the file. The Reviewer opens the candidate file and checks the value independently of that report.

Test a plausible substitution with a valid file. The [role-handoff example](../../examples/role-handoff/README.md) includes an offline test that scripts only the Investigator. Its first draft asks *which* observations were recorded when the user asked *how many*. The real command Reviewer requests a correction. Only the corrected artifact reaches the next stage.

A correction stays in the same stage. Tell the Worker how to use `review_feedback.report`, repair the candidate and recheck it. A Reviewer cannot repair the file by writing a better answer in its report.

## Before handing it back

- Run `simon-says validate workflow.toml --report` on the actual template. Compare the printed gates, labels and limits to the request. This checks the definition. It cannot prove that the input file exists in the project, the model is available or the command works.
- For workflows with decisions, script the intended success and the most consequential alternative with [scenarios](#preflight-and-scenario-tests). Test each destination. For review, test rejection → correction → pass and budget exhaustion. Count accepted transitions through `complete`, including repeat visits.
- For a workflow that writes files, exercise its command gate in a temporary clean Git project. Try a wrong or missing file and confirm the run takes the failure route or stops. [Agent fixtures](#run-a-workflow-against-scripted-agents) replace native roles only. Inspect every command first, especially child launches and fan-out, which may still invoke live providers.
- Inspect `simon-says trace RUN_DIR --json`, the accepted Git files and the result against the user's criteria. A successful process exit may mean Simon is waiting for a question or approval. Check `state.status`. For an interrupted action, inspect [recovery](../design/recovery.md) before retrying.
- Return the workflow path, required inputs and tools, what you tested, what remains unverified, and the exact launch command with a fresh run path. Identify any point that requires an operator and where to find the final result. If already authorized to run, report the actual status and evidence instead of asking again.

## Template reference

[Routes](#route-to-another-stage) · [Responses](#action-responses) · [Command example](#command-role-example) · [Files and context](#project-files-and-run-context) · [Human decisions](#clarification-and-approval) · [Scenarios](#preflight-and-scenario-tests) · [Attempts](#limit-worker-dispatches-per-stage) · [Fixtures](#run-a-workflow-against-scripted-agents) · [Sessions](#provider-sessions-and-process-limits)

Use ASCII letters, digits, `_` and `-` for identifiers. Every stage must be reachable from `start` and at least one route must lead to `complete`. Give each stage a Worker, an instructions file and `on_pass`. Describe the desired output in the instructions. A stage can produce a report, change files or do both. The `direct_handoff` flag means there is no Reviewer. It places no restriction on file changes. Specify how to handle partial results in the role instructions.

| Optional setting | Rule |
| --- | --- |
| `purpose` | Top-level description sent as `workflow_purpose` to ordinary roles. Isolated participants receive no parent purpose. |
| `reviewer` | Set `max_review_cycles` from 1 to 100. A value of 1 stops at the first `changes_required`. Use at least 2 to allow a correction. Omit the review limit and `approval_required` without a Reviewer. |
| `unblocker` | Handles a valid block. Without it a block stops the run. |
| `max_stage_transitions` | Top-level, 1–1000. Required for named routes and cycles. |
| `max_attempts` | Per stage visit, 1–100 Worker dispatches. [What counts](#limit-worker-dispatches-per-stage) |
| `timeout_seconds` | Per role, 1–86400, default 1800. A timeout leaves an uncertain action. Verify processes have stopped before recovery. |

A `command` role supplies a nonempty `argv` array executed directly without a shell. Omit `adapter`, `model`, `effort`, `profile` and `args`. An `agent` role requires `adapter = "codex"` or `"claude"` and a frozen `profile`. It may set `model`, `effort` and native `args`. Omit `argv`. Native permission options are trusted local configuration.

Simon does not check what a role produces. To enforce a shape or a domain rule, add a command gate: a command Reviewer, or a later command stage with declared routes. Freeze its script and baseline data in `frozen_project_files`. Run it as a Reviewer when ignored files left by the Worker must not influence it, since review checkouts start without them.

`inputs`, `protected_inputs`, `outputs`, `output_schema` and continuation `schema` were removed and are rejected for new runs. To migrate, move the file names into the instructions, the files that must not change into `frozen_project_files`, and the shape checks into a command gate. Runs already frozen keep their original checks.

A role can bind a tool cache or other writable directory to its own action scratch without relying on an inherited environment value:

```toml
[roles.fixer.scratch_env]
CARGO_TARGET_DIR = "compiler/target"
```

Every variable name must use uppercase ASCII letters, digits and underscores, beginning with a letter or underscore. Controller-owned, loader, shell and provider-sensitive environment variables are reserved. Each value must be a nonempty confined relative directory path without `.`, `..`, empty components, `.git`, control characters or symlinks. The controller creates the directories under each action's unique scratch area, passes the resolved paths to the subprocess, and records the exact mapping in the action packet and invocation before launch. A correction or later stage gets a different scratch directory; these bindings are not a persistent shared cache. The environment remains local trusted configuration, and subprocesses can still cause external side effects.

## Route to another stage

This partial example sends a reviewed issue to the repair stage, then returns to simulation. For a complete file, see [dynamic repair](../../examples/dynamic-repair/workflow.toml).

```toml
max_stage_transitions = 4

[stages.simulate]
# Define worker, reviewer, unblocker and instructions here.
on_pass = "complete"
max_review_cycles = 2

[stages.simulate.routes]
issues = "repair"
clean = "complete"

[stages.repair]
# Assign the authored repair profile as worker, with its own reviewer.
on_pass = "simulate"
max_review_cycles = 2
```

For a stage with `routes`, `on_pass` still needs to name a declared destination. For example, return `"route": "issues"` to reach `repair`. Omitting the label is an error, even for `clean`. Simon checks the label against the frozen route map.

- With no Reviewer, the Worker returns `route` in its `complete` response. Simon checks the checkpoint before advancing.
- With a Reviewer, the Reviewer returns `route` in its `pass` response by default.
- With a Reviewer and `route_selector = "worker"`, the Worker returns `route` in its `complete` response. Simon gives the Reviewer that label as `candidate_route`. The route takes effect only after the Reviewer passes the exact candidate. If the Reviewer requests changes, the Worker selects a route again on its next completion.

`max_stage_transitions` counts accepted transitions, including completion. Simon stops before dispatching work that cannot finish within the remaining budget. Reset leaves that limit in place. Review corrections and Unblocker retries have separate bounds.

For compatibility, `last_transition.review_action` and `last_transition.reviewed_commit` retain their historical field names. In a direct handoff they identify the completing Worker and its mechanically checked checkpoint; they do not indicate an independent review.

A finding such as a failing test can be a successful observation. Save the evidence and choose a declared route such as `issues`. Use `blocked` only when the role cannot do its job. A malformed response or provider failure stops execution for recovery.

For a repair loop, have the observing stage write its evidence to a tracked file and name it in the repair instructions. Only `frozen_project_files` are protected from change, and they are fixed at the run's baseline, so a command gate must check any later evidence that has to stay intact. The packet's `last_transition` identifies the prior stage, commit, action, route and reports. Correction feedback stays with the current stage.

Compare the [Worker-selected](../../examples/worker-dispatch/workflow.toml) and [Reviewer-selected](../../examples/dynamic-repair/workflow.toml) loops. A run manages one Git project. Reconcile effects in other repositories and external systems separately.

## Independent participants

A stage with `participants` runs several independent assignments of one unit at once. It has no `worker`, Reviewer, Unblocker, routes or `approval_required`, and there is no planner or coordinator. See [approval](#submission-approval) to hold its handoff.

```toml
[stages.investigate]
instructions = "investigate.md"
on_pass = "reconcile"
max_attempts = 2          # optional, per participant

[stages.investigate.participants]
a = "code_reader"
b = "code_reader"         # same role, separate assignment and session
c = "data_reader"
d = "data_reader"
```

- Declare 1 to 16 participants. IDs are lowercase letters, digits, `-` or `_`. See [conversation](#conversation-sessions-and-revision) for questions and revision.
- Each participant gets the same previous report, run context, instructions, frozen files and starting commit, in its own run and worktree under `RUN_DIR/participants/<stage>-v<visit>/<id>`. Simon omits the parent purpose and participant roster. Keep shared instructions, profiles, run context and incoming reports free of peer information when independence matters. This is separation of state, not a sandbox: a role with filesystem access can read sibling directories.
- All participants are required. The next role reads `last_transition.submissions`: one entry per participant, ordered by ID, with `participant`, `role`, configured `model` and `effort` (null for provider defaults), `commit`, `run_dir` and `report`. Each report is a separate JSON string, so text inside it cannot start another entry. Simon does not rank reports or merge files; a participant's files are in its `commit`.

**Retry.** `max_attempts = N` is one limit on a participant's dispatches, counting automatic retries and runs after a manual reset. While attempts remain, a known failure normally starts a fresh worktree `<id>.2`. The earlier attempt is kept and cannot be reset again. After an answer or revision request, Simon retries in the same assignment to retain the question history, discussions, prior reports and unfinished files. The retry packet names the rejected action in `retry_of`. Its edits may still be present alongside earlier drafts. Inspect them before completing, since Simon checkpoints the remaining changes. Agents start a fresh provider session. The new attempt is charged against the same limit. A moved HEAD or changed frozen authority file prevents dispatch. Known failures are a failed exit, a missing or unparseable response, a finished but unusable format correction, and a response the protocol refuses (wrong action ID, outcome or route). Without the setting there is no automatic retry. Blocked participants are never retried automatically. Timeouts, a lost controller, an unfinished format correction, checkout or Git check errors, and a native turn the provider reports as failed or incomplete are uncertain and wait for the operator.

**Recovery.** The stage stops with each unfinished participant and its directory in the stop reason. Completed participants are not run again. Before resetting, preserve any tracked drafts and commits you need elsewhere. Reset restores tracked files to the recorded checkpoint. It cannot reverse external effects or replenish the attempt budget. Once the limit is exhausted, the stage cannot advance on an earlier submission. If attempts remain, reconcile external effects and recover the named participant, then the parent:

```sh
simon-says reset RUN_DIR/participants/investigate-v1/c --acknowledge-external-effects
```

```sh
simon-says reset RUN_DIR --acknowledge-external-effects
```

```sh
simon-says resume RUN_DIR
```

Reset refuses while the participant checkout has nonignored untracked files; move them out first. If only the controller was lost, `resume RUN_DIR` re-enters the stage without a reset. `cancel RUN_DIR` stops all running participants. `trace` lists each participant run; use `trace` on one for its actions. Scenarios and agent fixtures do not cover participant stages. See the [offline example](../../examples/investigations/README.md).

## Conversation, sessions and revision

**Questions.** `run --conversation on|off`, or `simon-says conversation RUN_DIR on|off` while no controller holds the run, sets whether agents may ask. `on` lets every role return `clarify`; `off` refuses new questions and tells roles to proceed or report a blocker (an already pending question can still be answered). Unset, only roles with `clarification = true` may ask. Role instructions determine when to ask, including follow-ups on the same topic. There is no limit on follow-up questions, and continuing after an answer spends no `max_attempts` dispatch. No process waits for you, so waiting uses no calls or action timeout. A follow-up is simply another question: to ask for help drafting something, say so in your answer.

In a participant stage the others keep working. The stage stops as `awaiting_participants`; `trace` shows each question. `answer` accepts the parent run directory, then `resume` it. An answer or revision given while the parent is still running others restarts only that participant, promptly and without a second `resume`; `answer` and `revise` say when a controller is still running. Human `watch` prints each new question with its request ID. A role continuing after an answer keeps all its answers in the packet, and its prompt ends with the latest question and answer so it does not ask again.

If a native agent's question arrives in an invalid envelope (for example with a non-null `inspected_commit`) but names the running action and has a report and question, Simon asks once for a corrected envelope. A correction that changes the action, report or question is rejected.

**Sessions.** An answer or revision resumes the participant's own Codex or Claude session. `session = "resume_when_possible"` on an agent role also resumes it for a new assignment in the same run (a later stage for the same role, or the same participant in a later visit); the default is `always_fresh`. Claude ties sessions to a directory, so a new participant visit usually cannot resume. If no session was recorded, or the CLI reports that it does not exist before running anything, Simon starts a fresh session from the saved checkout, thread and report, and records `session_fallback` in the packet, submission and `trace`. Any other resume failure, or a resumed CLI reporting a different session ID, is uncertain and needs recovery; a `discuss` reply from it is discarded and the saved session is kept. Review and unblock actions always start fresh. A fallback stays recorded while the same assignment continues.

**Discuss an open question.** When you cannot answer yet, talk it over with the agent that asked, over as many turns and as long as you need:

```sh
simon-says discuss RUN_DIR --stdin
```

In a participant stage add `--participant d`. This answers nothing: the request ID, question, submission and checkout stay as they were, no attempt is spent, and you still finish with `answer --request ID`. The agent receives the action packet it asked from, its question and report, and the earlier exchanges. A Worker continues its own session; a review or unblock role has no saved session, so each turn is a disclosed fresh one in its review checkout. The exchanges are included in that assignment's later packets. A turn that changes tracked or nonignored files fails; its reply is not recorded, and the edits are left for you to inspect and undo before answering.

`discuss` is only for native agent roles, because it launches the role again. A command role asks and receives its answer through `clarify` and `answer`.

**Discuss and revise a submission.** Until a participant stage advances (while another participant is asking, working or stopped):

```sh
simon-says discuss RUN_DIR --participant d --text "What rules out a race?"
```

```sh
simon-says revise RUN_DIR --participant d --text "Check the retry path"
```

```sh
simon-says resume RUN_DIR
```

`discuss` sends the run context, the previous stage's handoff, the submitted report and the earlier thread, so a disclosed fresh session has them too. The original instructions and profile are marked as historical, and your message comes last as a conversation. It prints a reply and changes neither report nor checkpoint; it is refused if the role changes files, or is not a native agent. `revise` reopens only that participant, keeps the earlier report in its run state (`prior_submissions`), and asks for a replacement. Each submission carries a one-based `revision`: 1 for the first, 2 for its first replacement. `trace` shows the same number for the submission a participant holds or is working on. It spends no retry dispatch. A known failure during the replacement still spends a retry as described above.

## Submission approval

A participant stage advances as soon as every participant has submitted. To hold the handoff, set one of:

```toml
[stages.investigate]
approval = "group"       # one approval covers all current submissions
# approval = "individual"  # each participant's submission is approved on its own
```

`submissions` lists each report as it arrives, its `revision` and `commit`, who is still pending, and the `approval_id` to use (per submission, or `group.approval_id` once all have submitted):

```sh
simon-says submissions RUN_DIR
```

```sh
simon-says approve-submissions RUN_DIR --participant d --expected-approval ID
```

```sh
simon-says approve-submissions RUN_DIR --expected-approval ID
```

```sh
simon-says resume RUN_DIR
```

Use `--participant` for individual approvals only. Individual reports can be approved while other participants are still asking or running; a group approval needs every submission and a paused run. Approving runs nothing. If the run is paused, `resume` advances it once the required approvals exist; a controller that is still running picks up individual approvals itself. A paused run shows `awaiting_participants` and waiting uses no calls, attempts or timeout.

The ID is a hash of the run, frozen workflow, stage visit and the exact submissions: revision, commit and report. A revision changes it, so the replacement needs a fresh approval and the old ID is refused, even at the same commit. Other participants' individual approvals stand; a group approval does not survive any revision. `discuss` changes nothing, so approvals stand. Approval does not add a Reviewer, merge files or authorize external effects, and stages with one `worker` still use `approval_required` after a Reviewer.

## Action responses

Actions run with your user permissions. A command receives its scratch directory in `SIMON_SCRATCH` and the absolute path to its action packet in `SIMON_PACKET`. The packet records the action ID, stage, gate, frozen instructions, and any relevant feedback, routes, and checkpoint IDs.

The `feedback` list contains reports in order from the Worker, Reviewer and Unblocker during this stage visit. Its last item can be an Unblocker message. When a Reviewer requests changes, the correcting Worker also receives this field in new runs.

```json
{
  "review_feedback": {
    "action_id": "action-1",
    "role": "reviewer",
    "outcome": "changes_required",
    "inspected_commit": "<rejected candidate commit>",
    "report": "Restore the original question in investigation.json."
  }
}
```

Use the outer `action_id` for the current response. The nested ID identifies the review. The request survives clarification, unblocking and restart until the Worker submits a replacement, even at the same commit. Earlier runs can omit this field. After advancement, `last_transition.review_report` carries the passing review.

Commands write only the response to stdout and diagnostics to stderr. Native agents follow the injected protocol in their final message. Follow the instructions for any files and the gate rules below for the response. Copy IDs from the current packet. These examples illustrate different actions, with placeholders for real identities.

```json
{"action_id":"<worker action_id>","outcome":"complete","report":"Wrote notice.txt."}
```

```json
{"action_id":"<reviewer action_id>","outcome":"changes_required","inspected_commit":"<candidate_commit>","report":"The notice says 8 AM. Use the 9 AM opening time from facts.txt."}
```

```json
{"action_id":"<unblocker action_id>","outcome":"retry","report":"Confirmed the required service is reachable again."}
```

Return one JSON object with `action_id`, `outcome`, and `report`. The report may be an empty string. Only the role choosing a named route returns `route` on `complete` or `pass`, as applicable. Include commit fields as described below.

| Gate | Outcomes | Commit fields |
| --- | --- | --- |
| Worker | `complete`, `blocked` | `candidate_commit` is optional on `complete`. If omitted, Simon checkpoints the work. |
| Reviewer | `pass`, `changes_required`, `blocked` | `inspected_commit` on every response |
| Unblocker | `retry`, `blocked` | none |

A completing Worker can leave nonignored work for Simon to checkpoint. Ignored files stay in the checkout, outside checkpoints. A Worker that supplies `candidate_commit` must leave no uncommitted tracked or nonignored files. A Worker that returns `blocked` or `clarify` must leave HEAD unchanged; its uncommitted work is kept, not accepted, and the next Worker action continues from it. Reviewer and Unblocker run in separate detached checkouts. An Unblocker must not change tracked or nonignored files when returning `retry`. A Reviewer that returns `pass` or `changes_required` may leave such edits, and so may any role that returns `blocked` or `clarify`; the edits stay in that checkout and never enter the candidate. A verdict is still refused if the review checkout's HEAD moved or the Worker checkout changed. The reviewer must inspect the exact candidate. A correction returns feedback and the candidate to the same stage's Worker. One Unblocker retry is allowed per blocked attempt; a second block stops. A process ended by a signal has no exit code, so its effects are uncertain: it is never retried automatically and needs recovery. All subprocesses must wait for their children: surviving same-process-group descendants make an action uncertain. Escaped process groups cannot be reliably controlled.

A report may be a string, including an empty one, or a nonempty JSON object. Simon delivers the Worker's report to the next role in `last_transition.report`, with objects encoded as JSON text. Any passing review travels in `last_transition.review_report`. Only the declared `route` field selects a route.

For an opted-in role, `clarify` is a separate outcome. Follow the [clarification envelope](../design/clarification.md#authoring) instead of the regular gate table. It carries a question and no route or commit values.

## Command role example

A self-contained command-role example shows the complete protocol. Create these four tracked files in a clean Git project. Put your actual data in `input.txt`; this example treats that input and its executable helper as frozen authority.

```toml
# workflow.toml
schema_version = 1
name = "minimal-command"
start = "process"
frozen_project_files = ["workflow.toml", "job.py", "input.txt", "instructions.md"]

[roles.worker]
kind = "command"
argv = ["python3", "-B", "job.py"]
[roles.reviewer]
kind = "command"
argv = ["python3", "-B", "job.py"]
[roles.unblocker]
kind = "command"
argv = ["python3", "-B", "job.py"]

[stages.process]
worker = "worker"
reviewer = "reviewer"
unblocker = "unblocker"
instructions = "instructions.md"
on_pass = "complete"
max_review_cycles = 2
```

```python
# job.py
import json
import os
from pathlib import Path
import subprocess

packet = json.loads(Path(os.environ["SIMON_PACKET"]).read_text())
gate = packet["gate"]
response = {"action_id": packet["action_id"], "candidate_commit": None,
            "inspected_commit": None}
if gate == "worker":
    Path("result.json").write_text(json.dumps({"text": Path("input.txt").read_text().strip()}) + "\n")
    subprocess.run(["git", "add", "--", "result.json"], check=True)
    subprocess.run(["git", "-c", "commit.gpgsign=false", "commit", "-qm", "Create result"], check=True)
    response.update(outcome="complete", report="Created result.",
                    candidate_commit=subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip())
elif gate == "reviewer":
    head = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
    if head != packet["candidate_commit"]:
        raise ValueError("not reviewing the nominated candidate")
    valid = json.loads(Path("result.json").read_text()) == {"text": Path("input.txt").read_text().strip()}
    response.update(outcome="pass" if valid else "changes_required",
                    report="Checked result against input." if valid else "Correct the result.", inspected_commit=head)
else:
    response.update(outcome="blocked", report="This example cannot resolve the blocker automatically.")
print(json.dumps(response))
```

Create `instructions.md` containing “Copy the trimmed input into the text field of result.json and check it against the source.” Put a sample line in `input.txt`. Commit all four files, then run `simon-says validate workflow.toml` and `simon-says run /absolute/project/workflow.toml --project /absolute/project --run-dir /absolute/new/run`. The run directory's parent must exist. A command's stdout must contain the response envelope, not just its data artifact; write diagnostics to stderr. Simon can commit nonignored role work when the Worker omits `candidate_commit`. A Worker can still commit its own output and return the exact commit. In a reviewed stage, the Reviewer independently inspects the resulting exact candidate. In a real workflow, freeze every project-resident helper that affects checks or routing, including reviewer and Unblocker scripts, not only Worker scripts. The controller cannot infer those dependencies.

## Project files and run context

The engine validates mechanics and routes the Reviewer's decision; it does not decide whether that judgment is correct. Files a role must read have to be committed in the baseline or by an earlier accepted stage. Template instructions and profiles are frozen in the run snapshot, not reread from the original template during execution. See the README's trust boundary before running untrusted code.

A checkpoint holds tracked and nonignored files. Simon checkpoints new nonignored files as well as tracked changes. Ignored dependencies and test caches may stay in a managed checkout: they do not stop the run, are not reviewed, and are absent from a fresh review checkout. Ignore rules therefore decide what counts as the candidate, and a later command in the Worker checkout can see leftover ignored files. Reset keeps them. `cleanup-reviews` does not delete them: it keeps a blocked or clarifying review checkout that holds them, and one with a `pass` or `changes_required` that also has tracked or nonignored edits, and otherwise refuses until you preserve or remove them. Ignored files in the original source checkout are not copied or removed.

To preserve the user’s original task and constraints across every handoff, pass `--context /path/to/task.txt` to `run`. Simon Says snapshots the nonempty UTF-8 file (maximum 32 KiB) before creating the run, binds it into the run digest, and sends the same `run_context` to Worker, Reviewer and Unblocker, including after restart or correction. The original file can then change without changing the run. Context is task data: it cannot alter the frozen routes, contracts or limits. It is retained in the run snapshot and action packets and sent to configured providers. Native-provider prompts are supplied through stdin and limited to 4 MiB total; run context remains limited to 32 KiB. The exact prompt is retained in the action record.

Declare any project-resident authority that actions execute or rely on—such as a deterministic reviewer, helper, or simulator configuration—in top-level `frozen_project_files = ["review.py", "config.json"]`. Every entry must be a regular tracked file in the starting commit. Before invoking a role and before accepting a Worker candidate, the controller compares each file's Git blob identity and mode against that baseline; the controller checks those files before accepting candidates. A Worker cannot replace or relax those declared checks during the run. The engine cannot infer every indirect dependency of a script; the workflow author must declare the authoritative project files. Template instructions and profiles are separately captured in the snapshot.

## Clarification and approval

A role that may need a human answer sets `clarification = true` (the user can [override this per run](#conversation-sessions-and-revision)); it can then return `outcome: "clarify"` with a `question`, and the run waits in `awaiting_clarification` until `simon-says answer` and `resume`. The answer goes only to that role's next action in the same stage visit. See [clarification](../design/clarification.md) and `examples/clarification`.

For a workflow that must pause before publishing or retiring evidence, set `approval_required = true` on the stage whose reviewed output requires approval. The runner records the accepted candidate and stops at `awaiting_approval`. Inspect `status`, the candidate, and `simon-says inspect RUN_DIR/snapshot.json` (which includes the frozen original context), then explicitly run `simon-says approve RUN_DIR --expected-commit COMMIT --expected-digest DIGEST --expected-approval APPROVAL_ID [--note TEXT]`. The expected values must match the recorded accepted commit, frozen snapshot including run context, and unique pending approval ID shown by `status`. The ID binds approval to this specific Reviewer action, preventing a prior approval from being replayed for another stage even if its commit is unchanged. Approval is recorded in durable state, and the command continues the declared route until completion or the next stop. This is an explicit local-operator gate; it does not authenticate a remote user or approve other commits, workflows, or external side effects.

Approval verification enters a durable `approval_checking` state before Git checks, which can invoke trusted clean filters. If that check fails or is interrupted, the user must reconcile external effects and explicitly reset; reset returns the run to `awaiting_approval`, requiring a fresh explicit approval. A failed approval does not authorize continuation.

## Continue from a parent run

To carry accepted work into a revised workflow, add a `[continuation]` reuse contract (parent workflow name; per entry an id, the parent's source stage, this workflow's target stage, and a tracked path). Reused paths must be listed in `frozen_project_files`. Such a workflow is created with `simon-says continue preview` then `continue create`, never `run`. See [continuation](../design/continuation.md) for rules, limits and commands.

## Preflight and scenario tests

`simon-says validate workflow.toml --report` runs the same loader and validator as `run`, then lists each stage's Worker, Reviewer and Unblocker (with role kind), route selector, routes, `on_pass`, review limit, approval flag and the workflow's `max_stage_transitions`. Plain `validate` is unchanged.

A scenario is a TOML file of at most 64 KiB and 200 steps. It names a workflow relative to itself. Run it with `simon-says scenario scenario.toml`. This excerpt shows one intermediate step of the [complete reviewed loop](../../examples/scenarios/dynamic-repair/reviewed-repair-loop.toml).

```toml
schema_version = 1
name = "reviewed repair loop"
workflow = "../../dynamic-repair/workflow.toml"
expect = { status = "complete", stage_transitions = 3 }   # also: reason = "text"

[[steps]]
stage = "simulate"          # the action Simon must dispatch next
gate = "reviewer"           # worker, reviewer or unblocker
outcome = "pass"            # the scripted response
route = "issues"
then = { transition_to = "repair", route = "issues", checkpoint = "advanced" }
```

A step may set `outcome`, `report`, `route`, `candidate_commit`, `inspected_commit` and `action_id`, or give the exact response text as `raw` (`$ACTION_ID` is replaced); `raw` cannot be combined with any of those fields. After parsing, the runner gives a completing Worker without `candidate_commit` a simulated checkpoint, as the controller does, but keeps an explicit one. For structured Reviewer steps it supplies the current candidate as `inspected_commit`. `then` may assert `status`, `next_stage`, `next_gate`, `transition_to`, `route`, `checkpoint` (`advanced` or `unchanged`), `stop_reason`, `stage_transitions`, or `rejected = "text"` for a response the controller would refuse (an invalid envelope, undeclared route or identity error). `rejected` must be nonempty and cannot be combined with other `then` assertions. A rejected step must be the last, and `expect.status = "rejected"`. `expect.status` is required and exact: a scenario that ends before a terminal state, has steps after one, or stops unexpectedly fails with the step, expected value and actual value and exits nonzero. Valid `blocked` responses (which enter the Unblocker or stop) are distinct from rejected envelopes.

The runner loads the workflow with the production loader and drives the production `State` and `Response` types, so transition, review-cycle, retry and transition-budget behavior cannot drift from the controller. It never starts a provider, command, hook or Git, and it writes no files. A scenario uses controlled, scripted responses only.

What a scenario does **not** check: that a role can produce its scripted response; Git checkpoints, frozen files, file contents; the controller's one-shot format correction for model Workers; approval (a scenario can end at `awaiting_approval`); or any domain result. A passing scenario shows that the authored paths allow the intended behavior for those scripted responses, not that a model will choose them. It complements, and does not replace, real command and provider tests, domain verification, and the [v0 acceptance matrix](acceptance.md), and it does not make v0 accepted.

Examples: `examples/scenarios/dynamic-repair/` (reviewed loop with a changes-required correction, blocked then retry, explicit stop, repeated block, malformed and prohibited-field envelopes, undeclared route, transition-budget exhaustion) and `examples/scenarios/report-handoff/` (direct handoff). A structurally valid workflow can still miss the intended path. If `repair` in `dynamic-repair` ended with `on_pass = "complete"` instead of `"simulate"`, `validate` would pass and the reviewed-loop scenario would fail at the repair step (see `tests/scenario.rs`). Scenarios are written by authors or by a model asked to write them; review them like any other test.

## Limit Worker dispatches per stage

A stage may set `max_attempts = N` (1 to 100). Omit it for no limit; existing workflows behave as before.

- Simon counts each Worker invocation it dispatches in one visit to the stage: the first, every one after a Reviewer `changes_required`, after an Unblocker `retry`, and after `reset` of an interrupted action. Reviewer and Unblocker invocations are not counted, and neither is continuing after an answer or a requested revision. Review cycles keep their separate `max_review_cycles` limit.
- A command owns its internal retries. Simon neither counts those calls nor passes the remaining budget to the command.
- The count is saved when the action becomes `running`, before the role is invoked, so an interrupted or crashed dispatch stays spent. Reset, resume and restart never refund it. It returns to 0 only when the stage advances, so re-entering the stage through a route starts a new visit with a new budget.
- Before an over-budget Worker dispatch Simon stops with `stage attempt budget exhausted`. `resume` and `reset` cannot continue it; recover the checkpoint manually or start a continuation under a revised workflow. A cap does not authorize any retry by itself.
- `status` and `trace` show `stage_attempts` and, in `trace`, `max_attempts` for the current stage.

| What happened | Worker attempts charged | Where to look |
| --- | ---: | --- |
| A command Worker called a model twice internally | 1 | One Worker action. Check the command’s own logs or captured stderr for the two calls. |
| A Worker completed, a Reviewer requested changes, and the Worker ran again | 2 | Worker, Reviewer with `changes_required`, then a new Worker action |
| Simon corrected a malformed response within the first action | 1 | The action’s `format_correction` flag and `format-correction/` directory |
| The Worker continued after an operator answer | 0 additional | A new action in the same assignment |

In `simon-says trace RUN_DIR --json`, read `state.stage_attempts` for the current visit’s budget usage. Follow `actions[]` by `action_id`, `gate`, `role`, `recorded_outcome.response_outcome` and `disposition`. Each action’s `attempt` counts records for that stage and gate across visits. Use `evidence.dir` to inspect the original packet, provider output or correction. To make each correction visible to Simon, put the check in a Reviewer and return `changes_required` for a repairable candidate.

## Run a workflow against scripted agents

`simon-says run WORKFLOW --project P --run-dir R --agent-fixtures FIXTURES.json` replaces every native agent role (`kind = "agent"`) with a deterministic local adapter for that whole run. The workflow is not edited. Use it to test routes, review rejection and correction, `max_attempts` and command gates with no model call. Runnable example: `examples/agent-fixtures/` (see its README).

- The file holds `{"schema_version": 1, "responses": [...]}`. Responses are served in order, one per native agent action Simon dispatches. Each names `stage`, `gate` (`worker`, `reviewer`, `unblocker`), `role`, `outcome` (the normal outcomes for that gate), a `report` and optionally `route`. A Worker `complete` may include `writes`: confined project paths outside `frozen_project_files`, with full file content.
- Action and commit identities are real. The response carries the actual action id. A Reviewer inspects its review worktree HEAD. A Worker with `writes` leaves them uncommitted for Simon's normal checkpoint; without `writes` it names the current HEAD. Frozen files, checkout rules, routing, review cycles and `max_attempts` all apply unchanged. A bad scripted result is rejected like a bad real one.
- The file is frozen in the run snapshot and its digest. The next response is the number of fixture invocations already recorded in `actions/*/invocation.json`, including an interrupted one, so `reset` and `resume` never rewind or repeat a response. `trace --json` shows `agent_fixtures` (sha256, responses, served), and each fixture action's `invocation.json` has `adapter: "fixture"` and the exact entry used.
- It fails closed. A missing, exhausted or mismatched (stage, gate or role differs) response stops the run before an action is prepared. Nothing falls back to a live provider, and the format-correction call is disabled.
- Unsupported, rejected when the run starts: `clarify`, roles with `clarification` or `resume_worker_session`, writes to frozen files or on non-Worker responses, workflows with no native agent role, and `continue create`.
- **Command roles are not scripted.** They run for real, with their normal side effects, and may call models themselves. Simon neither inspects nor governs their internals; fixtures only replace Simon's own native agent adapters.

## Provider sessions and process limits

Answers, revisions and `session = "resume_when_possible"` are covered under [conversation](#conversation-sessions-and-revision). For an optional Orchestrate-style correction session, set `resume_worker_session = true` on a Codex agent role. After a verified Worker action, the controller may reuse that Worker's observed canonical session UUID for a same-stage review correction or bounded Unblocker retry **within the same uninterrupted controller invocation**. It never resumes Reviewer or Unblocker sessions and clears the handle after a passing review, even for a route back to the same named stage. This option does not itself recover a handle after a process exit, crash, explicit reset or `resume` command. The invocation record stores any exact `session_in` before process start and the outcome records the provider-observed ID. A resumed action reporting a different session remains uncertain and requires explicit recovery; if no valid ID was observed, a later action starts fresh rather than using `--last`. The option currently supports Codex only and rejects `--ephemeral`; it defaults to false. The complete frozen packet and current feedback are still sent on every action. Provider session history lives outside the run's Git checkpoints and shares the provider's local trust boundary. Reusing context is not guaranteed to reduce tokens or cost.

Claude roles use the provider’s own defaults unless the workflow supplies native options. Simon does not inject sandbox or permission settings.

Native agent streams must be valid JSON events and include their successful terminal event (`turn.completed` after the last completed agent message for Codex; `result` with `subtype=success` and `is_error=false` for Claude). Malformed events, later work, an explicit failed turn or a missing terminal event leave the action uncertain even if the process exits zero. This fail-closed contract depends on the native CLI's event format; incompatible CLI versions require adapter verification.

For Codex, started items must have distinct nonempty IDs of at most 512 bytes and must complete in the same turn. At most 4,096 items may be outstanding at once; an update must refer to an outstanding item. A stream that exceeds these bounds stops as uncertain.

Each managed Git command has a fixed 60-second deadline and 64 MiB limit per output stream. A slow legitimate repository or checkout filter can exceed these bounds and stop the run; the deadline is not an automatic retry or rollback. Git preflight occurs before a run record exists, and a failed preflight can still have invoked trusted filters with external effects. Once checkout or an action may have started, a timeout leaves a durable uncertain initialization, preparation or running state requiring explicit reconciliation. On timeout the controller attempts to terminate the owned Git process group, but a stuck or escaped process can remain; verify processes exited before recovery. A cleanup timeout can occur after some verified review worktrees have been removed; inspect the remaining registrations and confirm processes exited before explicitly retrying cleanup.

## Adopt a legacy Reviewer

A Reviewer may echo the exact candidate in `candidate_commit` and must identify that same commit as `inspected_commit`. If an older run stopped solely because a successful Reviewer echoed its candidate, use:

```sh
simon-says adopt-reviewer RUN_DIR --expected-action ACTION --expected-candidate COMMIT \
  --acknowledge-external-effects
```

Confirm the action and its descendants have exited and reconcile external effects first. Simon rechecks the recorded action, frozen workflow, and both worktrees. If the adoption check is interrupted, reconcile its processes and repeat with `--reconcile-check`.

## Adopt a completed Worker

Older runs could stop because a completed Worker left ignored files; new actions allow them. If the checkout holds untracked files that do not belong to the candidate, preserve them outside the checkout first. Adoption also supports older runs that stopped because Simon rejected a nonempty object report. Confirm that the action and its descendants have exited, then reconcile external effects before running the command.

```sh
simon-says adopt-worker RUN_DIR --expected-action ACTION --expected-candidate COMMIT \
  --acknowledge-external-effects
```

Use the recorded candidate commit. If Simon still needs to checkpoint the work, pass the current Worker HEAD so Simon can verify the starting point and create the candidate. Adoption requires a successful recorded Worker with an intact response, matching packet and invocation, and no resumed provider session. The run's question setting must be the one the action was dispatched with, so do not change it with `conversation` before adopting (the same applies to `adopt-reviewer`). Simon rechecks the result and records the next state. Inspect `status` before resuming.

Older Worker invocations that used Simon's sandbox wrapper require the prior binary or manual reconciliation. Before checking Git, adoption records `adoption_checking`. If checking fails or is interrupted, reconcile the processes and external effects and repeat the adoption command with `--reconcile-check`. Adoption relies on local records and the same user trust boundary.
