# V0 acceptance matrix

**Scope:** Simon CLI and its bundled examples. Automated tests should provide explicit source/log evidence rather than broad “verified” claims.

## Embedded guidance

- From outside a checkout, follow every listed guide command using only the binary. Unknown paths identify the index to consult.
- Install the same `simon-says` skill for either or both supported clients. Repeat installation and removal without overwriting custom instructions or removing unrelated files.

## Template and authority

| Case | Required result |
| --- | --- |
| Valid model-authored two-stage template | Loads, validates, snapshots, and executes without Rust changes |
| Unknown stage/role/transition | Prelaunch validation failure |
| Missing instruction/profile | Prelaunch validation failure |
| Removed `inputs`, `protected_inputs`, `outputs`, `output_schema` or continuation `schema` | Prelaunch rejection naming the field and its replacement; runs frozen earlier keep their checks |
| Unreachable terminal or unsupported cycle | Prelaunch validation failure |
| Invalid or escaping file path | Prelaunch validation failure |
| Run directory inside source Git common directory | Reject before creating the run, even when the Git directory is separate from the source checkout |
| Live template modified after initialization | Running instance still uses frozen snapshot or refuses altered authority; never silently switches |
| Original run context modified or removed after initialization | All roles and retries receive the same frozen original task; the digest changes if stored context changes |
| Approval required after review | Stop for explicit approval bound to a unique review ID, accepted commit and frozen digest; no later stage runs first |
| Approval verification interrupted | Persist uncertain checking state; refuse replay until explicit recovery |
| Empty report or malformed domain result | Reaches the configured command gate, which selects a declared route |
| Frozen project file altered by a Worker | Reject the candidate before review |

## Execution

| Case | Required result |
| --- | --- |
| Two-stage happy path | One launch executes all gates in order and records completion |
| Command Worker | Produces envelope and candidate Git commit satisfying same protocol |
| Agent Worker | Uses exact configured adapter/model/effort/profile and records receipt |
| Reviewer starts | Inspects exact submitted commit in clean detached review environment |
| Reviewer pass | Accepts stage and follows declared `on_pass` or the reviewed declared route label |
| Reported issue dispatches an authored role | A reviewed issue selects a frozen route to the configured repair role; the accepted repair can route back to verification without Rust domain logic |
| Conditional route invalid or missing | Fail closed; never dispatch an undeclared destination |
| Stage `max_attempts` exhausted | Count Simon Worker dispatches per stage visit, persist the count, stop before the next dispatch; resume and reset cannot refresh it |
| Workflow transition budget exhausted | Stop durably before dispatching additional work; reset cannot extend the limit |
| Routed approval | Persist the reviewed route through restart and reject altered route or review evidence |
| Reviewer requests changes | Same-stage Worker gets the original contract, mixed history and the exact Reviewer request bound to its action and candidate. A replacement clears the request. |
| Reviewer repeats changes past configured limit | Durable bounded stop with inspectable evidence |
| Reviewer wrong inspected commit | Fail closed; no stage advancement |
| Invalid action ID/outcome/JSON | Fail closed with reset-required or equivalent mechanically safe stop |
| Wrong Git HEAD, non-descendant commit, dirty candidate | Fail closed and retain last safe checkpoint |
| Test run leaves an ignored cache | Run finishes, resumes and resets; the cache stays outside checkpoints and is not removed |
| Reset would overwrite a file Git does not track | Refuse and leave the file in place |
| Worker blocked or asking with unfinished work | Keep the work without accepting it; retry or answer continues from it |
| Reviewer edits its checkout, then blocks or asks | Candidate unchanged; the edited review checkout is retained |
| Reviewer passes or requests changes after editing its checkout | Verdict applies to the reviewed commit; edits kept, unaccepted, and survive cleanup. Moved review HEAD or altered candidate is refused |
| Native question in an invalid envelope | One correction without repeating work; a changed action, question or report, or a wrong original ID, is refused |
| Answer or revision while the parent controller runs | CLI says it is picked up; human `watch` shows new questions and request IDs |
| Forged action ID or undeclared route | Cannot advance |
| Four participants use the same filenames | Separate worktrees and sessions from one commit; next role receives four attributed reports, even if one imitates another's header |
| A participant's initial action is rejected | Only it is retried, in a new worktree, within `max_attempts`; the others are not dispatched again |
| Known failure after an answer or revision | Retry that assignment within its limit, keeping the thread, draft and revision history. Discard the rejected provider session |
| Unfinished work changes frozen gate code | No continued Worker runs the changed code |
| Participant asks several times and waits longer than its timeout across a restart | Thread, work and provider session kept; no attempt spent; others unaffected |
| Participant is answered or revised while a sibling still runs | Only it restarts, before the sibling finishes |
| Role process is ended by a signal | Evidence kept; explicit recovery; no automatic retry, including after parent resume |
| Fresh-session discussion fallback | Packet keeps the previous stage's handoff, report, thread and run context |
| Adoption with questions set on or off | Eligible Worker and Reviewer actions adopt; a tampered setting is refused |
| Provider reports the session unknown before running | One disclosed fresh session; any other resume failure is not replayed |
| Discuss a submitted report | Report, checkpoint and attempts unchanged |
| Discuss an open question over several turns | Same request ID and question; state, unfinished work and attempts unchanged; the answering turn sees the exchanges |
| Discussion of an open question changes files | Turn fails, question stays open |
| Discuss a command role, asking or submitted | Refused; the command does not run again |
| Clarification carries a report | Visible to the operator and returned with the answer |
| Revise one participant | Only it runs again; the earlier report is retained |
| Participant stage without `approval` | Advances once every participant has submitted |
| `approval = "group"` | Held, without calls, until one approval of all current submissions; any revision makes it stale |
| `approval = "individual"` | Reports approvable as they arrive; a revision needs a fresh approval for that participant only, even at the same commit |
| Manual reset followed by a failure | Counts against the same per-participant limit as automatic retries |
| Format correction does not finish | Uncertain; never replayed |
| Controller lost after collected reports are published | `resume` completes from matching evidence and stops on conflicting evidence |
| Controller lost during a participant stage | `resume` keeps completed participants and never replays an interrupted one |

## Recovery

| Case | Required result |
| --- | --- |
| Worker reports valid `blocked` | Unblocker receives originating gate and full feedback |
| Unblocker returns `retry` | Original gate is requeued using correct Git checkpoint and preserved context |
| Unblocker returns `blocked` | Clean durable stop |
| Second semantic block in same bounded attempt | Stop; no recursive Unblocker loop |
| Provider process fails | Recorded stop; no guessed replay or false completion |
| Kill process after persistent `running` | Fresh process detects uncertain work and requires explicit recovery |
| Resume valid ready state | Starts correct next action without consulting chat history |
| Reset | Verifies controlled worktree and checkpoint before destructive action; refuses unsafe checkout |
| Unknown external side effect during crash | Does not claim rollback or automatically replay without operator decision |
| Git filter or checkout hangs | Bounded process-group timeout; preflight reports no run was created, while interrupted checkout/action remains durably uncertain and is never replayed automatically |

## Regression and proof of generality

- Exercise Worker, Reviewer and Unblocker transitions, including a deliberate rejection and recovery.
- Run two different standalone workflows through the same CLI without source changes. The data report and independent participant examples cover sequential review and concurrent handoff.
- External projects manage their own compatibility checks and release schedules.
- Status and logs report what actually occurred: action ID, stage, role, provider config, candidate and accepted commits, feedback, stop reason, and recovery instructions.
- Documentation labels any untested provider/sandbox combination, external side effects, and non-implemented feature honestly.

## Recommended test tiers

1. Pure parser/state routing tests (no subprocess): high coverage of legal/illegal transitions.
2. Fake role invoker with controlled Git fixture: deterministic full controller tests.
3. Real command worker + Git integration tests, including kill/restart.
4. Bounded provider smoke tests with recorded version/limits.
5. Verify the packaged CLI against standalone workflows from different domains.

V0 is **not** accepted merely because an agent reports that a test passed; tests must have process artifacts or verifiable fixture results.
