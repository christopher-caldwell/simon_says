# Operator clarification

A role may stop the run with one freeform question and continue, as a fresh action, after an explicit answer. No Orchestrate/UI/transport knowledge exists, and the existing `trace`/`watch` report progress. Session continuation, the run-level question setting and participant revision are described in the [authoring guide](../implementation/authoring-guide.md#conversation-sessions-and-revision).

## Authoring

Unless the user set the run to `on` or `off`, a role opts in with `clarification = true` in its `[roles.*]` table (any kind, any gate: Worker, Reviewer or Unblocker). The field is part of the frozen workflow. If questions are disabled, Simon rejects a `clarify` outcome. A finished, rejected participant action follows the same bounded retry policy as any other protocol failure. An interrupted turn with uncertain effects still requires explicit recovery.

The response contract is prompt-only (there is no provider-enforced response schema; artifacts are checked by command gates). An opted-in role's prompt adds `clarify` to the listed outcomes. It sees `packet.clarification = {"may_ask": true, "answers": [...]}` and a prompt paragraph. It asks by returning:

```json
{"action_id": "<packet action_id>", "outcome": "clarify", "report": "<freeform context, may be empty>",
 "question": "<=4096 bytes, nonblank", "candidate_commit": null, "inspected_commit": null}
```

The report is saved with the question, shown by `status` and `trace`, and returned with the answer in `clarification.answers[].report` when nonempty. No `route`. A Worker must not move HEAD; uncommitted work is kept without being accepted.

## Controller behavior

On a valid `clarify` the asking run saves `status = "awaiting_clarification"` and `state.pending_clarification`, then pauses. Other participants keep working. The asking role does not advance, count a review cycle or transition, approve, checkpoint or accept anything, and dispatches nothing. `resume` is refused while the question is open. `reset` does not apply.

`request_id` is `clr-` + a random UUID drawn from OS randomness for each ask and persisted in `pending_clarification`. It is opaque and stable until answered. It is not derived from the run directory name (two projects can both have a run called `demo`); `answer` accepts it only for the run whose state holds it, at that run's recorded stage, gate and visit. Follow-up questions are not capped, and the dispatch that continues after an answer spends no `max_attempts`.

`answer` takes the run lock (a racing second reply fails with "run is already open" or "not awaiting"), requires `awaiting_clarification` and the exact pending id, rechecks stage/gate/role against the frozen workflow, and requires the worktree HEAD to be the recorded checkpoint, with no uncommitted tracked or nonignored changes unless they are unfinished work kept from a Worker's `clarify` or `blocked`. Otherwise nothing is written; `reset` is unavailable while a question is open, so restore the checkout to the named commit manually before retrying. On success the answer is appended to `state.clarifications` and the status becomes `ready` at the same stage and gate. It runs nothing; the operator then runs `resume`.

The next action is a fresh action id of the same role and gate, with the same candidate, checkpoint, review identity and bounds. Its packet has `clarification.answers = [{request_id, question, answer, report?}]` for that role, gate and visit only. `run_context` is untouched. Answers are cleared when the stage advances; an answer is never given to another role, gate or visit. Approval gates are unaffected: an answer never approves anything.

## Discussing before answering

`simon-says discuss <run_dir> [--participant ID] (--stdin | --text "...")` talks to the native agent that asked, without answering. It takes the run lock for that one turn, applies the same stage, role and checkout checks as `answer`, and leaves the pending question and its request ID in place. See [conversation](../implementation/authoring-guide.md#conversation-sessions-and-revision). Command roles and agent-fixture runs are refused before anything is launched.

## CLI/JSON contract

Discover (`status` and `trace --json`; trace is the stable view):

```
simon-says trace <run_dir> --json
.state.status == "awaiting_clarification"
.state.pending_clarification = {request_id, action_id, stage, gate, role, visit, author, question, report?}
.state.answered_clarifications = [{request_id, action_id, role, gate, answer_bytes}]   # no text
.next_steps[0]  # human-readable command
```
`status` shows the same `state.pending_clarification` and `state.clarifications` (which includes answer text). `watch` treats `awaiting_clarification` as needing an operator and ends.

Answer:

```
printf '%s' "$ANSWER" | simon-says answer <run_dir> --request <request_id> --stdin
simon-says answer <run_dir> --request <request_id> --text "..."     # visible in process listings
```
Exactly one of `--stdin`/`--text`. Answer is UTF-8, nonblank, at most 16384 bytes (leading/trailing whitespace kept as given). Success: exit 0 and one JSON line
`{"schema":1,"result":"answered","run_id":...,"request_id":...,"status":"ready","next":"simon-says resume <run_dir>"}`. Failure: nonzero exit, message on stderr, nothing recorded (wrong or stale id, another run, duplicate, empty/oversized, wrong status, unexpected checkout change, lock held).

For automated handoff use `simon-says resume <run_dir> --after-answer <request_id>`. Under the run lock this requires the matching answer to be the last one recorded and no subsequent action to have started. A stale retry cannot restart a later action.

For manual operation use `simon-says resume <run_dir>`; progress and completion appear in `trace`/`watch` as usual. The `applied` event for the asking action has `response_outcome: "clarify"` and `status_after: "awaiting_clarification"`.

## Records

`events.jsonl` gets `clarification_requested` (ids, role, stage, gate, visit) and `clarification_answered` (ids, answer byte length and SHA-256, never the text). Answer text is in `state.json` and in the next action's `packet.json`; protect run directories like the rest of the same-user boundary.

## Limits

- One question per ask, freeform; no schema for answers, multiple choice, timeouts, notifications or transport.
- A clarification recorded in an action outcome but not applied (crash between outcome and state save) is uncertain: reset, as for any action. `adopt-worker`/`adopt-reviewer` do not adopt `clarify`.
- `scenario` tests do not model `clarify`.
- The answer is trusted operator input; it is evidence for the role, not authority to change routes, limits or approvals.
- Tests: `tests/clarification.rs` and `tests/conversation.rs` (real CLI; command roles and scripted Codex and Claude; restart between ask and answer).
