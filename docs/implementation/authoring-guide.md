# Authoring a workflow

Use `examples/data-report/workflow.toml` as an executable starting point. An optional top-level `purpose` describes the reusable workflow and is included in every action packet. The workflow and its instruction, profile and schema paths are relative to the template directory. Inputs and outputs are paths relative to the project Git root. Names use ASCII letters, digits, `_` and `-`. All stages must be reachable from `start`, with at least one route to `complete`. Define named roles and assign a Worker to each stage; agent roles use profiles. A stage may also name a Reviewer and an Unblocker. When a Reviewer is present, set `max_review_cycles` from 1 to 100. When omitted, leave `max_review_cycles` and `approval_required` out; the controller advances directly after checking the Worker checkpoint and outputs. A blocked action without an Unblocker stops with its report. A simple workflow uses acyclic `on_pass` destinations; a workflow with named routes or cycles must also set `max_stage_transitions` from 1 to 1000.

Each role may set `timeout_seconds` from 1 to 86400 (default 1800); on timeout the controller attempts to stop its process group and leaves an uncertain action requiring explicit recovery. A stuck or escaped process can remain: verify processes have exited before recovery. A `command` role provides a nonempty `argv` array and runs directly, without a shell. Command roles must omit the agent-only fields `adapter`, `model`, `effort`, `profile`, and `args`; include all command arguments in `argv`. Use the stage's frozen `instructions` file for a command role's instructions. `agent` roles support `codex` and `claude`, an optional model, effort and native args, and a required frozen profile; agent roles must omit `argv`. Model and native permission options are trusted local configuration. Run `simon-says validate <template>` before running. The controller checks inputs and outputs are regular files tracked at the recorded commit. A stage may omit `outputs` if the role can pass its result in the response report. A stage may name one JSON output schema when it has exactly one output. Schema validation uses draft-07; absent `$schema` means draft-07. References and selected newer-draft keywords are rejected. The conservative keyword check also rejects those words as property names. Unknown schema extensions may be ignored by the validator; use draft-07 assertions and test the contract. Arbitrary semantic claims belong in review instructions or a deterministic reviewer.

A role can bind a tool cache or other writable directory to its own action scratch without relying on an inherited environment value:

```toml
[roles.fixer.scratch_env]
CARGO_TARGET_DIR = "compiler/target"
```

Every variable name must use uppercase ASCII letters, digits and underscores, beginning with a letter or underscore. Controller-owned, loader, shell and provider-sensitive environment variables are reserved. Each value must be a nonempty confined relative directory path without `.`, `..`, empty components, `.git`, control characters or symlinks. The controller creates the directories under each action's unique scratch area, passes the resolved paths to the subprocess, and records the exact mapping in the action packet and invocation before launch. A correction or later stage gets a different scratch directory; these bindings are not a persistent shared cache. The environment remains local trusted configuration, and subprocesses can still cause external side effects.

Native agent streams must be valid JSON events and include their successful terminal event (`turn.completed` after the last completed agent message for Codex; `result` with `subtype=success` and `is_error=false` for Claude). Malformed events, later work, an explicit failed turn or a missing terminal event leave the action uncertain even if the process exits zero. This fail-closed contract depends on the native CLI's event format; incompatible CLI versions require adapter verification.

For Codex, started items must have distinct nonempty IDs of at most 512 bytes and must complete in the same turn. At most 4,096 items may be outstanding at once; an update must refer to an outstanding item. A stream that exceeds these bounds stops as uncertain.

## Route to another stage

This workflow excerpt sends a reviewed issue to the repair stage, then returns to simulation.

```toml
max_stage_transitions = 4

[stages.simulate]
# Define worker, reviewer, unblocker, instructions, inputs and outputs here.
on_pass = "complete"
max_review_cycles = 2

[stages.simulate.routes]
issues = "repair"
clean = "complete"

[stages.repair]
# Assign the authored repair profile as worker, with its own reviewer and outputs.
on_pass = "simulate"
max_review_cycles = 2
```

For a stage with `routes`, `on_pass` still needs to name a declared destination. The selected label determines where the run goes. Simon checks the label against the frozen route map.

- With no Reviewer, the Worker returns `route` in its `complete` response. Simon checks the checkpoint and outputs before advancing.
- With a Reviewer, the Reviewer returns `route` in its `pass` response by default.
- With a Reviewer and `route_selector = "worker"`, the Worker returns `route` in its `complete` response. Simon gives the Reviewer that label as `candidate_route`. The route takes effect only after the Reviewer passes the exact candidate. If the Reviewer requests changes, the Worker selects a route again on its next completion.

`max_stage_transitions` counts accepted transitions, including completion. Simon stops before dispatching work that cannot finish within the remaining budget. Reset leaves that limit in place. Review corrections and Unblocker retries have separate bounds.

For compatibility, `last_transition.review_action` and `last_transition.reviewed_commit` retain their historical field names. In a direct handoff they identify the completing Worker and its mechanically checked checkpoint; they do not indicate an independent review.

If finding a domain problem is an expected result, have the role record it as an output and return a valid `complete` response with the appropriate declared route. A `blocked` response means the action could not complete; it enters the stage's configured Unblocker, or stops if none is configured, rather than choosing a normal stage route. An invalid envelope or a failed provider process stops the controller, so it cannot be treated as a domain issue report. Pass an issue report as a tracked, schema-validated output of the observation stage and declare it as an input to the repair stage. To keep a previous reviewed artifact unchanged while a stage edits other files, also declare it in that stage's `protected_inputs = ["issue.json"]`. Every protected path must appear in `inputs`, must not appear in `outputs`, and must be a regular tracked file at the stage's starting checkpoint. The controller compares the candidate's Git blob and mode against that checkpoint before review. Unlisted inputs remain editable, which allows a repair stage to modify source inputs intentionally. Actions run with the invoking user’s permissions. The repair action's `last_transition` packet field identifies the prior reviewed commit, action, stage and selected route; the preceding completed role’s report is available as `last_transition.report`; correction feedback remains local to its stage. Authors must define the issue contract and review criteria; the controller does not interpret domain errors. A workflow uses one isolated Git project: changes to separate source repositories or external side effects require explicit workflow-owned integration and remain subject to the trust boundary. See `examples/worker-dispatch` for an executable Worker-selected repair loop, `examples/dynamic-repair` for a Reviewer-selected version, and `examples/data-dispatch` for an unrelated structured-data audit and normalization loop. Both use the same controller and deterministic fixture roles.

A self-contained command-role example shows the complete protocol. Create these four tracked files in a clean Git project. Put your actual data in `input.txt`; this example treats that input and its executable helper as frozen authority.

```toml
# workflow.toml
schema_version = 1
name = "minimal-command"
start = "process"
frozen_project_files = ["workflow.toml", "job.py", "input.txt"]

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
inputs = ["input.txt"]
outputs = ["result.json"]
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

Create `instructions.md` with the stage instructions, and `input.txt` with the input. Commit all four files, then run `simon-says validate workflow.toml` and `simon-says run /absolute/project/workflow.toml --project /absolute/project --run-dir /absolute/new/run`. The run directory's parent must exist. A command's stdout must contain the response envelope, not just its data artifact; write diagnostics to stderr. Simon can commit nonignored role work when the Worker omits `candidate_commit`. A Worker can still commit its own output and return the exact commit. In a reviewed stage, the Reviewer independently inspects the resulting exact candidate. In a real workflow, freeze every project-resident helper that affects checks or routing, including reviewer and Unblocker scripts, not only Worker scripts. The controller cannot infer those dependencies.

## Action responses

Actions run with your user permissions. A command receives its scratch directory in `SIMON_SCRATCH` and the absolute path to its action packet in `SIMON_PACKET`. The packet records the action ID, stage, gate, frozen instructions, declared files, and any relevant feedback, routes, and checkpoint IDs.

Write one JSON response to stdout with `action_id`, `outcome`, and a nonempty `report`. The role responsible for choosing a named route also returns `route` on `complete` or `pass`, as applicable. Include commit fields as described below.

| Gate | Outcomes | Commit fields |
| --- | --- | --- |
| Worker | `complete`, `blocked` | `candidate_commit` is optional on `complete`. If omitted, Simon checkpoints the work. |
| Reviewer | `pass`, `changes_required`, `blocked` | `inspected_commit` on every response |
| Unblocker | `retry`, `blocked` | none |

A completing Worker can leave nonignored role work for Simon to checkpoint. Ignored files stop the run and are preserved. A Worker that supplies `candidate_commit` must leave its checkout clean. A blocked Worker must leave HEAD and checkout unchanged; dirty partial work stops for explicit recovery instead of invoking the Unblocker. Reviewer and Unblocker run in separate detached checkouts and must leave them unchanged. The reviewer must inspect the exact candidate. A correction returns feedback and the candidate to the same stage's Worker. One Unblocker retry is allowed per blocked attempt; a second block stops. All subprocesses must wait for their children: surviving same-process-group descendants make an action uncertain. Escaped process groups cannot be reliably controlled.

Each managed Git command has a fixed 60-second deadline and 64 MiB limit per output stream. A slow legitimate repository or checkout filter can exceed these bounds and stop the run; the deadline is not an automatic retry or rollback. Git preflight occurs before a run record exists, and a failed preflight can still have invoked trusted filters with external effects. Once checkout or an action may have started, a timeout leaves a durable uncertain initialization, preparation or running state requiring explicit reconciliation. On timeout the controller attempts to terminate the owned Git process group, but a stuck or escaped process can remain; verify processes exited before recovery. A cleanup timeout can occur after some verified review worktrees have been removed; inspect the remaining registrations and confirm processes exited before explicitly retrying cleanup.

A report may be a string or a nonempty JSON object. Simon delivers the Worker's report to the next role in `last_transition.report`, with objects encoded as JSON text. Any passing review travels in `last_transition.review_report`. Only the declared `route` field selects a route.

## Adopt a legacy Reviewer

A Reviewer may echo the exact candidate in `candidate_commit` and must identify that same commit as `inspected_commit`. If an older run stopped solely because a successful Reviewer echoed its candidate, use:

```sh
simon-says adopt-reviewer RUN_DIR --expected-action ACTION --expected-candidate COMMIT \
  --acknowledge-external-effects
```

Confirm the action and its descendants have exited and reconcile external effects first. Simon rechecks the recorded action, frozen workflow, both worktrees, and output contracts. If the adoption check is interrupted, reconcile its processes and repeat with `--reconcile-check`.

## Adopt a completed Worker

If a completed Worker stopped because its checkout contains ignored or untracked files, preserve and reconcile those files outside the checkout first. Adoption also supports older runs that stopped because Simon rejected a nonempty object report. Confirm that the action and its descendants have exited, then reconcile external effects before running the command.

```sh
simon-says adopt-worker RUN_DIR --expected-action ACTION --expected-candidate COMMIT \
  --acknowledge-external-effects
```

Use the recorded candidate commit. If Simon still needs to checkpoint the work, pass the current Worker HEAD so Simon can verify the starting point and create the candidate. Adoption requires a successful recorded Worker with an intact response, matching packet and invocation, valid outputs, and no resumed provider session. Simon rechecks the result and records the next state. Inspect `status` before resuming.

Older Worker invocations that used Simon's sandbox wrapper require the prior binary or manual reconciliation. Before checking Git, adoption records `adoption_checking`. If checking fails or is interrupted, reconcile the processes and external effects and repeat the adoption command with `--reconcile-check`. Adoption relies on local records and the same user trust boundary.

## Continue from a parent run

A role that may need a human answer sets `clarification = true`; it can then return `outcome: "clarify"` with a `question`, and the run waits in `awaiting_clarification` until `simon-says answer` and `resume`. The answer goes only to that role's next action in the same stage visit. See [clarification](../design/clarification.md) and `examples/clarification`.

To carry accepted work into a revised workflow, add a `[continuation]` reuse contract (parent workflow name; per entry an id, the parent's source stage, this workflow's target stage, a tracked path and a frozen schema). Reused paths must be listed in the target stage's `inputs` and in `frozen_project_files`. Such a workflow is created with `simon-says continue preview` then `continue create`, never `run`. See [continuation](../design/continuation.md) for rules, limits and commands.

## Project files and run context

The engine validates mechanics and routes the Reviewer's decision; it does not decide whether that judgment is correct. Input files must be committed in the baseline or created and accepted by a previous stage. Template instructions and schemas are frozen in the run snapshot, not reread from the original template during execution. See the README's trust boundary before running untrusted code.

After checkpointing, managed Worker, Reviewer and Unblocker checkouts must remain free of untracked and ignored files (empty ignored directory trees are permitted, though their existence can affect later commands and they will not appear in a fresh review checkout) even when tools create caches. An ignored file is not in the candidate commit and would be absent from a fresh review checkout, so allowing it to affect a later action would break the reviewed-checkpoint guarantee. Configure caches under `SIMON_SCRATCH` or disable them (for example, use `python3 -B` or `PYTHONDONTWRITEBYTECODE=1` for Python). Simon checkpoints new nonignored files as well as tracked changes. If an action leaves ignored files, it stops for explicit reconciliation; the controller does not delete them. Ignored files in the original source checkout are not copied or removed by this check.

To preserve the user’s original task and constraints across every handoff, pass `--context /path/to/task.txt` to `run`. Simon Says snapshots the nonempty UTF-8 file (maximum 32 KiB) before creating the run, binds it into the run digest, and sends the same `run_context` to Worker, Reviewer and Unblocker, including after restart or correction. The original file can then change without changing the run. Context is task data: it cannot alter the frozen routes, contracts or limits. It is retained in the run snapshot and action packets and sent to configured providers. Native-provider prompts are supplied through stdin and limited to 4 MiB total; run context remains limited to 32 KiB. The exact prompt is retained in the action record.

For an optional Orchestrate-style correction session, set `resume_worker_session = true` on a Codex agent role. After a verified Worker action, the controller may reuse that Worker's observed canonical session UUID for a same-stage review correction or bounded Unblocker retry **within the same uninterrupted controller invocation**. It never resumes Reviewer or Unblocker sessions and clears the handle after a passing review, even for a route back to the same named stage. The handle is intentionally not recovered after a process exit, crash, explicit reset or `resume` command; the next Worker starts fresh. The invocation record stores any exact `session_in` before process start and the outcome records the provider-observed ID. A resumed action reporting a different session remains uncertain and requires explicit recovery; if no valid ID was observed, a later action starts fresh rather than using `--last`. The option currently supports Codex only and rejects `--ephemeral`; it defaults to false. The complete frozen packet and current feedback are still sent on every action. Provider session history lives outside the run's Git checkpoints and shares the provider's local trust boundary. Reusing context is not guaranteed to reduce tokens or cost.

Claude roles use the provider’s own defaults unless the workflow supplies native options. Simon does not inject sandbox or permission settings.

For a workflow that must pause before publishing or retiring evidence, set `approval_required = true` on the stage whose reviewed output requires approval. The runner records the accepted candidate and stops at `awaiting_approval`. Inspect `status`, the candidate, and `simon-says inspect RUN_DIR/snapshot.json` (which includes the frozen original context), then explicitly run `simon-says approve RUN_DIR --expected-commit COMMIT --expected-digest DIGEST --expected-approval APPROVAL_ID [--note TEXT]`. The expected values must match the recorded accepted commit, frozen snapshot including run context, and unique pending approval ID shown by `status`. The ID binds approval to this specific Reviewer action, preventing a prior approval from being replayed for another stage even if its commit is unchanged. Approval is recorded in durable state, and the command continues the declared route until completion or the next stop. This is an explicit local-operator gate; it does not authenticate a remote user or approve other commits, workflows, or external side effects.

For a study workflow, an author can define separate stages and profiles for Investigator, Supervisor, Analyzer, and Fixer: carry the original question as run context; have the Supervisor collect structural evidence and backlog issues without deciding the outcome; hand the Analyzer the frozen question and accepted evidence; and place an approval gate before any later finalization or retirement stage. Fixing backlog issues can be a separate stage or workflow without silently replacing the analysis. The engine starts fresh native provider invocations. Codex exec emits distinct recorded thread IDs; whether those sessions appear as the separate Desktop chats you expect is not verified. The engine does not schedule spaced future checks. A workflow requiring those capabilities needs an external integration, and an approval gate alone does not authorize deleting arbitrary data.

Approval verification enters a durable `approval_checking` state before Git checks, which can invoke trusted clean filters. If that check fails or is interrupted, the user must reconcile external effects and explicitly reset; reset returns the run to `awaiting_approval`, requiring a fresh explicit approval. A failed approval does not authorize continuation.

Declare any project-resident authority that actions execute or rely on—such as a deterministic reviewer, helper, or simulator configuration—in top-level `frozen_project_files = ["review.py", "config.json"]`. Every entry must be a regular tracked file in the starting commit. Before invoking a role and before accepting a Worker candidate, the controller compares each file's Git blob identity and mode against that baseline; the controller checks those files before accepting candidates. A Worker cannot replace or relax those declared checks during the run. The engine cannot infer every indirect dependency of a script; the workflow author must declare the authoritative project files. Template instructions, profiles, and schemas are separately captured in the snapshot.

## Preflight and scenario tests

`simon-says validate workflow.toml --report` runs the same loader and validator as `run`, then lists each stage's Worker, Reviewer and Unblocker (with role kind), route selector, routes, `on_pass`, review limit, approval flag and the workflow's `max_stage_transitions`. Plain `validate` is unchanged.

A scenario asserts what the frozen workflow does with scripted responses. It is a TOML file, at most 64 KiB and 200 steps, that names a workflow relative to itself and runs with `simon-says scenario scenario.toml`:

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

The runner loads the workflow with the production loader and drives the production `State` and `Response` types, so transition, review-cycle, retry and transition-budget behavior cannot drift from the controller. It never starts a provider, command, hook or Git, and it writes no files. Role commands and agents are not run, so a scenario uses controlled, scripted responses only.

What a scenario does **not** check: that a role can produce its scripted response; Git checkpoints, tracked outputs, JSON schemas, protected and frozen files; the controller's one-shot format correction for model Workers; approval (a scenario can end at `awaiting_approval`); or any domain result. A passing scenario shows that the authored paths allow the intended behavior for those scripted responses, not that a model will choose them. It complements, and does not replace, real command and provider tests, domain verification, and the [v0 acceptance matrix](acceptance.md), and it does not make v0 accepted.

Examples: `examples/scenarios/dynamic-repair/` (reviewed loop with a changes-required correction, blocked then retry, explicit stop, repeated block, malformed and prohibited-field envelopes, undeclared route, transition-budget exhaustion) and `examples/scenarios/report-handoff/` (direct handoff). A structurally valid workflow can still miss the intended path. If `repair` in `dynamic-repair` ended with `on_pass = "complete"` instead of `"simulate"`, `validate` would pass and the reviewed-loop scenario would fail at the repair step (see `tests/scenario.rs`). Scenarios are written by authors or by a model asked to write them; review them like any other test.

## Limit Worker dispatches per stage

A stage may set `max_attempts = N` (1 to 100). Omit it for no limit; existing workflows behave as before.

- Simon counts each Worker invocation it dispatches in one visit to the stage: the first, every one after a Reviewer `changes_required`, after an Unblocker `retry`, after a clarification answer, and after `reset` of an interrupted action. Reviewer and Unblocker invocations are not counted. Review cycles keep their separate `max_review_cycles` limit.
- Each dispatch is opaque. Simon does not look inside it, count or limit whatever retries the role performs, or pass the budget to the role. `max_attempts = 5` with five internal retries per dispatch permits 25 internal tries by design. Simon's one response-format correction call inside an action is part of that action and is not a separate attempt.
- The count is saved when the action becomes `running`, before the role is invoked, so an interrupted or crashed dispatch stays spent. Reset, resume and restart never refund it. It returns to 0 only when the stage advances, so re-entering the stage through a route starts a new visit with a new budget.
- Before an over-budget Worker dispatch Simon stops with `stage attempt budget exhausted`. `resume` and `reset` cannot continue it; recover the checkpoint manually or start a continuation under a revised workflow. A cap does not authorize any retry by itself.
- `status` and `trace` show `stage_attempts` and, in `trace`, `max_attempts` for the current stage.

## Run a workflow against scripted agents

`simon-says run WORKFLOW --project P --run-dir R --agent-fixtures FIXTURES.json` replaces every native agent role (`kind = "agent"`) with a deterministic local adapter for that whole run. The workflow is not edited. Use it to test routes, review rejection and correction, `max_attempts` and artifact checks with no model call. Runnable example: `examples/agent-fixtures/` (see its README).

- The file holds `{"schema_version": 1, "responses": [...]}`. Responses are served in order, one per native agent action Simon dispatches. Each names `stage`, `gate` (`worker`, `reviewer`, `unblocker`), `role`, `outcome` (the normal outcomes for that gate), a nonempty `report` and optionally `route`. A Worker `complete` may include `writes`: declared stage `outputs` paths with full file content.
- Action and commit identities are real. The response carries the actual action id. A Reviewer inspects its review worktree HEAD. A Worker with `writes` leaves them uncommitted for Simon's normal checkpoint; without `writes` it names the current HEAD. Schema checks, frozen inputs, clean-checkout rules, routing, review cycles and `max_attempts` all apply unchanged. A bad scripted result is rejected like a bad real one.
- The file is frozen in the run snapshot and its digest. The next response is the number of fixture invocations already recorded in `actions/*/invocation.json`, including an interrupted one, so `reset` and `resume` never rewind or repeat a response. `trace --json` shows `agent_fixtures` (sha256, responses, served), and each fixture action's `invocation.json` has `adapter: "fixture"` and the exact entry used.
- It fails closed. A missing, exhausted or mismatched (stage, gate or role differs) response stops the run before an action is prepared. Nothing falls back to a live provider, and the format-correction call is disabled.
- Unsupported, rejected when the run starts: `clarify`, roles with `clarification` or `resume_worker_session`, writes outside declared outputs or on non-Worker responses, workflows with no native agent role, and `continue create`.
- **Command roles are not scripted.** They run for real, with their normal side effects, and may call models themselves. Simon neither inspects nor governs their internals; fixtures only replace Simon's own native agent adapters.
