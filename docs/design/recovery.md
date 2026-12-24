# Inspect and recover a run

Run `simon-says status RUN_DIR` (or `trace`, below) first. The JSON shows `state.status`, the current stage and gate, the last accepted commit, the candidate when present, and the stop reason when available. You can read it while a run is active.

Look for `packet.json` and `invocation.json` under `actions/action-N/`, along with stdout, stderr, and any outcome or failure record. A process receipt can help trace a launch. A crash can leave the receipt missing, and the operating system can reuse process IDs.

## Watch and trace

`simon-says trace RUN_DIR [--json]` and `simon-says watch RUN_DIR [--json] [--timeout-seconds N]` are read-only. They never take the run lock, write, or signal a process, and a viewer can be closed or killed at any time without affecting the run. `watch` follows until the run completes, stops, needs an operator or has a recorded failure, and prints the allowed next steps. A `running` status is only what `state.json` last recorded; neither viewer infers that a controller or action process is alive. Output shows paths and byte counts for provider logs rather than their contents, and truncates reports.

For each action, `disposition` separates a *recorded* outcome from a *committed* one, because `outcome.json` is written before validation: `committed` (applied to state), `outcome_recorded_not_committed` (current action, validation or acceptance did not complete), `reset_not_committed`, `cancelled_not_committed`, `in_flight`, `no_commit_record` (state moved on but no event; state is authoritative) and `unknown_legacy` (run predates `events.jsonl`; not reconstructed).

## Cancel a running action

```sh
simon-says cancel RUN_DIR --expected-action action-N
```

The command checks that `action-N` is the recorded running action and that some process holds the run lock (a momentary shared advisory-lock probe, released at once; it can only make a controller starting in that instant fail to open the run, and it never creates the lock file). It then publishes `actions/action-N/cancel-request.json` (run id, action id, workflow digest) atomically without overwriting. It signals nothing and holds no lock afterwards. The viewers (`trace`, `watch`) never lock. A request is bound to that one action directory, so it never applies to a later action. An existing invalid, oversized or mismatched file is refused rather than called a request. The receipt is neutral: whether the controller honored the request is decided by the controller and shown by `trace`. Ordering, enforced only by the controller that owns the child:

1. Request observed while the process runs (polled every 50 ms), or before launch: the controller kills the action's own process group, reaps the leader and requires the group to be empty. Format-correction invocations honour the same request.
2. Request durable after the process exited but before the final check: the controller checks once after `outcome.json` is recorded (before any correction, checkpoint or transition) and once more immediately before applying the transition. A request seen at the first check leaves no checkpoint. A request first seen at the second check leaves the action unaccepted, but a checkpoint commit or correction output may already exist as unaccepted evidence; reset restores the recorded checkpoint. Either way no transition happens, a request can never cause a pass, and the recorded outcome is evidence only.
3. The cutoff is that final check. A request that becomes durable after it loses, even if the state has not yet been saved, because the controller does not look again. Likewise for requests after the transition, approval or run end. Such requests are ignored and `trace` shows `late_not_applied`. A request published just before the cutoff may also lose; the command cannot know.

A confirmed cancellation sets `stopped` ("cancelled by operator"), keeps stdout/stderr and any partial work, writes `cancel-outcome.json`, and dispatches nothing more; `resume` refuses. If the group could not be shown empty, the controller exits with the action still `running`: uncertain, with `failure.json`. In both cases reconcile external effects and use `reset --acknowledge-external-effects`; Simon never replays the action automatically.

Cancellation relies on Unix process groups under the same user account. Confirmation covers only the action's process group. Descendants that left it (new session or group), detached daemons and external effects (API calls, databases) are not stopped or undone. `cancel` refuses when no process holds the lock, because a stale `running` state gives no controller to act and Simon will not signal a recorded PID. Cancelling during preparation, approval, or adoption is refused. An approval or adoption check is not cancellable.

## Choose the command that matches the state

| Recorded state | What to do |
| --- | --- |
| `ready` | Run `simon-says resume RUN_DIR` to continue from the recorded checkpoint. |
| `preparing` or `running` after an interruption or failure | Inspect the action and reconcile its effects before choosing reset or adoption. Simon refuses to replay uncertain work on `resume`. A role process ended by a signal is in this state, including inside a participant stage. |
| `stopped` | Read the stop reason. Reset can requeue some stops, such as an exhausted review cycle. The workflow transition limit and a stage `max_attempts` budget still apply after reset: both stop reasons are final for the run. |
| `initializing` | Use `recover-init` to reconcile the recorded checkout reservation. See the instructions below if checkout creation may have started. |
| `awaiting_participants` | Answer questions, or read `submissions` and record any required `approve-submissions`; then `resume`. |
| `awaiting_approval` | Inspect the candidate and use `approve` with the exact pending approval ID, accepted commit, and snapshot digest. |
| `approval_checking` after an interruption | Reconcile the interrupted check. Reset returns the run to `awaiting_approval` so you can approve again. |
| `adoption_checking` after an interruption | Reconcile the interrupted check before retrying the adoption command with `--reconcile-check`. |
| `complete` | Read the outputs in `worktree/`. Use `cleanup-reviews` if you want to remove completed, clean review worktrees. A review checkout with edits from a `blocked` or `clarify`, or tracked or nonignored edits from a `pass` or `changes_required`, is kept. Otherwise cleanup refuses a checkout with ignored files until you preserve or remove them. |

## Continue in a linked successor run

When the stopped run's workflow needs a new stage or repair path, `simon-says continue preview` and `continue create` start a new, independent run from the parent's verified accepted checkpoint and selected evidence. The parent is not changed or completed, and nothing but that evidence and the original run context is inherited. The parent must be `stopped` or `ready`, with no process holding its lock; reconcile uncertain states first. An interrupted creation is finished with `recover-init`. See [continuation](continuation.md).

## Review, blockers, and response failures

A completing Worker advances after Simon checks its checkpoint. If the stage has a Reviewer, that Reviewer inspects the exact candidate first. A `changes_required` result sends the review report back to the Worker in the same stage. The stage's `max_review_cycles` limits this loop.

A valid `blocked` result can send the problem to the configured Unblocker. The Unblocker can return `retry` to requeue the original gate once. If that gate blocks again on the retry, or the stage has no Unblocker, the run stops.

Provider failures and invalid responses leave the action uncertain. For a Worker using a model, Simon makes one request to correct the response format if the original response is malformed JSON or a valid completion omits its required route. The request uses the same configured model in a new invocation and asks it to preserve the original work. Simon records the attempt in the original action's `format-correction/` directory. If the correction fails or is interrupted, recovery is explicit. See the [authoring guide](../implementation/authoring-guide.md) for the response protocol.

## Reset an action

Confirm the previous processes and their descendants have exited. Reconcile any external effects, such as API calls or database writes. Preserve any tracked edits you need, including unfinished work kept from a blocked action, before resetting.

```sh
simon-says reset RUN_DIR --acknowledge-external-effects
simon-says status RUN_DIR
```

Reset verifies the managed Worker checkout and restores its recorded Git checkpoint, discarding tracked changes there. Ignored files stay. It refuses if nonignored untracked files are present, or if the restore would overwrite a file Git does not track. After reset, run `resume` if the state is `ready`. Use `approve` for `awaiting_approval`.

## Recover a checkout or recorded result

- A recorded initialization reservation can continue with `simon-says recover-init RUN_DIR`. If creation may have started, confirm processes exited, reconcile external effects, and add `--acknowledge-external-effects`. Use `--adopt-existing` for a verifiable checkout or `--retry-create` when the target is absent and unregistered. Unidentifiable and legacy checkouts may require manual reconciliation.
- `adopt-worker` can recover certain recorded successful Worker actions, including older runs that stopped because the checkout contained ignored files. [Worker adoption](../implementation/authoring-guide.md#adopt-a-completed-worker)
- `adopt-reviewer` can recover a legacy Reviewer that was rejected for echoing its exact candidate. [Reviewer adoption](../implementation/authoring-guide.md#adopt-a-legacy-reviewer)
- To continue after a review approval, use `simon-says approve RUN_DIR --expected-approval ID --expected-commit COMMIT --expected-digest DIGEST`. The values come from `state.pending_approval.approval_id`, `state.pending_approval.commit` and `snapshot_digest` in `status`. Approving continues the frozen route.
- `simon-says cleanup-reviews RUN_DIR --acknowledge-processes-exited` removes clean, verified review worktrees from a completed run. The action records and Worker checkout remain available.
