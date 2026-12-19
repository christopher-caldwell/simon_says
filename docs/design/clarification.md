# Operator clarification

A role may stop the run with one freeform question and continue, as a fresh action, after an explicit answer. Nothing else about the run changes: no provider session is used, no Orchestrate/UI/transport knowledge exists, and the existing `trace`/`watch` report progress.

## Authoring

A role opts in with `clarification = true` in its `[roles.*]` table (any kind, any gate: Worker, Reviewer or Unblocker). The field is part of the frozen workflow. A role that has not opted in cannot ask: its `clarify` response is an invalid response and the action is uncertain (reset required). Existing workflows are unchanged; their packets and prompts gain nothing.

The response contract is prompt-only (there is no provider-enforced response schema; `output_schema` validates artifacts). An opted-in role's prompt adds `clarify` to the listed outcomes. It sees `packet.clarification = {"may_ask": true, "answers": [...]}` and a prompt paragraph. It asks by returning:

```json
{"action_id": "<packet action_id>", "outcome": "clarify", "report": "why it cannot proceed",
 "question": "<=4096 bytes, nonblank", "candidate_commit": null, "inspected_commit": null}
```

No `route`. A Worker must leave its checkout exactly at the starting checkpoint (the same rule as `blocked`; otherwise the action is uncertain and nothing is recorded); Reviewer checkouts are verified pristine as usual.

## Controller behavior

On a valid `clarify` the run saves `status = "awaiting_clarification"` and `state.pending_clarification`, then stops (exit 0). It does not advance, count a review cycle or transition, approve, checkpoint or accept anything, and dispatches nothing. `resume` is refused while the question is open. `reset` does not apply.

`request_id` is `clr-` + a random UUID drawn from OS randomness for each ask and persisted in `pending_clarification`. It is opaque and stable until answered. It is not derived from the run directory name (two projects can both have a run called `demo`); `answer` accepts it only for the run whose state holds it, at that run's recorded stage, gate and visit. At most 3 answered questions per role/gate/stage visit; the next ask stops the run (`stop_reason` "clarification limit reached for this stage visit").

`answer` takes the run lock (a racing second reply fails with "run is already open" or "not awaiting"), requires `awaiting_clarification` and the exact pending id, rechecks stage/gate/role against the frozen workflow, and requires the worktree to be the clean recorded checkpoint (`verify_candidate`). Otherwise nothing is written; `reset` is unavailable while a question is open, so a dirty checkout must be restored to the named commit manually before retrying. On success the answer is appended to `state.clarifications` and the status becomes `ready` at the same stage and gate. It runs nothing; the operator then runs `resume`.

The next action is a fresh action id of the same role and gate, with the same candidate, checkpoint, review identity and bounds. Its packet has `clarification.answers = [{request_id, question, answer}]` for that role, gate and visit only. `run_context` is untouched. Answers are cleared when the stage advances; an answer is never given to another role, gate or visit. Approval gates are unaffected: an answer never approves anything.

## CLI/JSON contract

Discover (`status` and `trace --json`; trace is the stable view):

```
simon-says trace <run_dir> --json
.state.status == "awaiting_clarification"
.state.pending_clarification = {request_id, action_id, stage, gate, role, visit, author, question}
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
`{"schema":1,"result":"answered","run_id":...,"request_id":...,"status":"ready","next":"simon-says resume <run_dir>"}`. Failure: nonzero exit, message on stderr, nothing recorded (wrong or stale id, another run, duplicate, empty/oversized, wrong status, dirty or changed checkout, lock held).

For automated handoff use `simon-says resume <run_dir> --after-answer <request_id>`. Under the run lock this requires the matching answer to be the last one recorded and no subsequent action to have started. A stale retry cannot restart a later action.

For manual operation use `simon-says resume <run_dir>`; progress and completion appear in `trace`/`watch` as usual. The `applied` event for the asking action has `response_outcome: "clarify"` and `status_after: "awaiting_clarification"`.

## Records

`events.jsonl` gets `clarification_requested` (ids, role, stage, gate, visit) and `clarification_answered` (ids, answer byte length and SHA-256, never the text). Answer text is in `state.json` and in the next action's `packet.json`; protect run directories like the rest of the same-user boundary.

## Limits

- One question per ask, freeform; no schema for answers, multiple choice, timeouts, notifications or transport.
- A clarification recorded in an action outcome but not applied (crash between outcome and state save) is uncertain: reset, as for any action. `adopt-worker`/`adopt-reviewer` do not adopt `clarify`.
- `scenario` tests do not model `clarify`.
- The answer is trusted operator input; it is evidence for the role, not authority to change routes, limits or approvals.
- Tests: `tests/clarification.rs` (real CLI; command roles and a fake Codex; restart between ask and answer).
