# Inspect and recover a run

Run `simon-says status RUN_DIR` first. The JSON shows `state.status`, the current stage and gate, the last accepted commit, the candidate when present, and the stop reason when available. You can read it while a run is active.

Look for `packet.json` and `invocation.json` under `actions/action-N/`, along with stdout, stderr, and any outcome or failure record. A process receipt can help trace a launch. A crash can leave the receipt missing, and the operating system can reuse process IDs.

## Choose the command that matches the state

| Recorded state | What to do |
| --- | --- |
| `ready` | Run `simon-says resume RUN_DIR` to continue from the recorded checkpoint. |
| `preparing` or `running` after an interruption or failure | Inspect the action and reconcile its effects before choosing reset or adoption. Simon refuses to replay uncertain work on `resume`. |
| `stopped` | Read the stop reason. Reset can requeue some stops, such as an exhausted review cycle. The workflow transition limit still applies after reset. |
| `initializing` | Use `recover-init` to reconcile the recorded checkout reservation. See the instructions below if checkout creation may have started. |
| `awaiting_approval` | Inspect the candidate and use `approve` with the exact pending approval ID, accepted commit, and snapshot digest. |
| `approval_checking` after an interruption | Reconcile the interrupted check. Reset returns the run to `awaiting_approval` so you can approve again. |
| `adoption_checking` after an interruption | Reconcile the interrupted check before retrying the adoption command with `--reconcile-check`. |
| `complete` | Read the outputs in `worktree/`. Use `cleanup-reviews` if you want to remove completed, clean review worktrees. |

## Review, blockers, and response failures

A completing Worker advances after Simon checks its checkpoint and declared outputs. If the stage has a Reviewer, that Reviewer inspects the exact candidate first. A `changes_required` result sends the review report back to the Worker in the same stage. The stage's `max_review_cycles` limits this loop.

A valid `blocked` result can send the problem to the configured Unblocker. The Unblocker can return `retry` to requeue the original gate once. If that gate blocks again on the retry, or the stage has no Unblocker, the run stops.

Provider failures and invalid responses leave the action uncertain. For a Worker using a model, Simon makes one request to correct the response format if the original response is malformed JSON or a valid completion omits its required route. The request uses the same configured model in a new invocation and asks it to preserve the original work. Simon records the attempt in the original action's `format-correction/` directory. If the correction fails or is interrupted, recovery is explicit. See the [authoring guide](../implementation/authoring-guide.md) for the response protocol.

## Reset an action

Confirm the previous processes and their descendants have exited. Reconcile any external effects, such as API calls or database writes. Preserve any tracked edits you need before resetting.

```sh
simon-says reset RUN_DIR --acknowledge-external-effects
simon-says status RUN_DIR
```

Reset verifies the managed Worker checkout and restores its recorded Git checkpoint, discarding tracked changes there. It refuses to proceed if the checkout contains untracked or ignored files. After reset, run `resume` if the state is `ready`. Use `approve` for `awaiting_approval`.

## Recover a checkout or recorded result

- A recorded initialization reservation can continue with `simon-says recover-init RUN_DIR`. If creation may have started, confirm processes exited, reconcile external effects, and add `--acknowledge-external-effects`. Use `--adopt-existing` for a verifiable checkout or `--retry-create` when the target is absent and unregistered. Unidentifiable and legacy checkouts may require manual reconciliation.
- `adopt-worker` can recover certain recorded successful Worker actions, including runs that stopped because the checkout contained ignored files. [Worker adoption](../implementation/authoring-guide.md#adopt-a-completed-worker)
- `adopt-reviewer` can recover a legacy Reviewer that was rejected for echoing its exact candidate. [Reviewer adoption](../implementation/authoring-guide.md#adopt-a-legacy-reviewer)
- To continue after a review approval, use `simon-says approve RUN_DIR --expected-approval ID --expected-commit COMMIT --expected-digest DIGEST`. The values come from `state.pending_approval.approval_id`, `state.pending_approval.commit` and `snapshot_digest` in `status`. Approving continues the frozen route.
- `simon-says cleanup-reviews RUN_DIR --acknowledge-processes-exited` removes clean, verified review worktrees from a completed run. The action records and Worker checkout remain available.
