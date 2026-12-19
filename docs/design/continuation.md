# Continue a stopped run in a linked successor

A workflow is frozen when a run starts, so a defect in its plan cannot be fixed in place. `simon-says continue` instead creates a **new, independent run** with a revised frozen workflow. It starts from one accepted Git checkpoint of a named parent run and reuses selected structured evidence, after the operator has previewed and affirmed exactly that. It is not a live migration, a replay or a way to mark the parent's work complete.

## What is reused and what runs again

Reused, each one verified. The successor's checkout is the parent's **complete accepted baseline**, not only the selected files, so the operator must select the **full declared evidence set** (every `reuse` id, in any order) and at least one entry must target the successor's start stage. A partial selection is refused because it would leave declared inputs in the checkout unvalidated.

- The parent's **accepted checkpoint** commit becomes the successor's baseline (`state.accepted_commit` of the parent, produced by the parent's most recent accepted transition).
- Each **selected evidence file**: a regular tracked file at that commit, with its mode, Git blob ID, SHA-256 and size recorded.
- The parent's **frozen run context**, copied verbatim and bound into the successor's digest. A continuation cannot change it.

Never inherited: stage completion, transition counts, approvals or pending approvals, provider sessions, action records, reports and feedback, candidate commits, dirty or ignored files, any commit that is not the accepted checkpoint, and any external effect. The successor starts at **its own `start` stage** with normal review, approval, bounds and protections. Every stage it routes to runs again.

A Git checkpoint is not evidence that an external side effect (an API call, a database write, a simulation batch) happened exactly once. The revised workflow's roles must decide how to treat such effects, and the operator must reconcile them first.

## The reuse contract

The revised workflow declares what it may reuse. The table is part of the frozen snapshot, and the reviewer of the workflow, not the operator, decides it.

```toml
[continuation]
parent_workflow = "study-v1"          # exact name of the parent workflow

[[continuation.reuse]]
id = "prepared"                       # selectable by the operator
source_stage = "prepare"              # parent stage whose accepted transition produced it
target_stage = "collect"              # stage of this workflow that consumes it
path = "prepared.json"                # same tracked path in the parent checkpoint and here
schema = "prepared.schema.json"       # frozen draft-07 schema
```

Load-time rules: unique ids and paths; the target stage exists and lists `path` in `inputs`; `path` is in `frozen_project_files`, so no stage can change reused evidence; `schema` is a frozen, valid draft-07 file. A workflow with a `[continuation]` table is started only by `continue create`; `run` refuses it.

Compatibility, checked against the parent when previewing: the parent workflow name matches; the parent source stage lists `path` as an output and declares an output schema that is **byte-identical** to the contract's schema; the evidence validates against that schema; and, if the parent source stage required approval, the parent state records an approval bound to that checkpoint, the parent's digest and the review action of the accepting transition (a stage visited repeatedly can share a commit).

## Provenance rules

A parent is acceptable only if all of these hold. Otherwise preview and create both refuse.

- No process holds its run lock (preview probes the lock; create holds it exclusively for the whole operation). Status is `stopped` or `ready`. `preparing`, `running`, `approval_checking`, `adoption_checking`, `initializing`, `awaiting_approval` and `complete` are refused: reconcile with `reset`, `recover-init`, adoption or approval first.
- The requested checkpoint equals the parent's recorded `accepted_commit`, descends from its baseline, and equals the `reviewed_commit` of its last accepted transition whose `to_stage` is its current stage. Candidates, arbitrary HEAD commits and older checkpoints are refused. This means only evidence from the **most recent** accepted transition can be reused; to reuse an earlier output, the contract's `source_stage` must be that most recent stage.
- The parent's candidate, if any, is reported by preview and ignored.

## Preview, then affirm

```sh
simon-says continue preview --parent PARENT_RUN --template revised/workflow.toml \
  --checkpoint ACCEPTED_COMMIT --evidence prepared --reason "why this continuation"
```

Preview is read-only and creates nothing. It prints the lineage, both workflow digests, the evidence identities, what is reused, what is not inherited, what runs again, parent actions after the checkpoint (whose effects Simon neither reuses nor reconciles) and a `plan_digest`. The plan digest covers the lineage (including the parent's canonical location), the successor digest, the parent's current state, its action counter, the exact list of later actions shown and the source repository, so a reset followed by new attempts, or any other change to the parent, template, evidence, checkpoint or reason produces a different plan.

```sh
simon-says continue create --parent PARENT_RUN --template revised/workflow.toml \
  --checkpoint ACCEPTED_COMMIT --evidence prepared --reason "why this continuation" \
  --run-dir NEW_RUN --expected-parent-run ID --expected-parent-digest D \
  --expected-successor-digest D --expected-plan D --acknowledge-external-effects
```

Create recomputes everything under the parent's lock and refuses if any expected value differs. It writes the successor `ready` at its start stage and runs nothing; use `status` and `trace`, then `resume`. The checkout uses the parent's recorded source repository, which must be clean. The destination must be outside the parent run (symlinks resolved; nothing is written first), and its final name, which becomes the run id, must be valid UTF-8 and differ from the parent's run id.

## Lineage, interruption and retries

The lineage (parent run ID and canonical directory, both digests, parent workflow, checkpoint, reason, context digest and each evidence file's path, schema, mode, blob ID, SHA-256 and size) is stored in the successor's snapshot and its digest. `status` shows it as `continuation`; `trace` prints it. Every action packet of the successor carries it, and the packet of a stage that consumes evidence also carries the verified content (`continuation_evidence`). Evidence is re-read from the checkpoint before each action, and the frozen-file check prevents later change.

Creation uses the existing initialization records. The successor is first saved as `initializing` with a checkout intent whose baseline is the checkpoint and whose source HEAD is pinned. If creation stops there, the run cannot resume; `recover-init` completes it, after re-verifying that lineage, checkpoint and evidence blobs still agree (a mismatch is refused). Retrying `continue create` with an existing destination never replaces, rebinds or resumes it: it reports whether that run is this exact continuation (and, if `initializing`, to use `recover-init`) or a different run. Two simultaneous creations to one destination have exactly one winner. Several different successors from one parent are independent runs; Simon does not record them in the parent.

## Limits

- macOS and the same-user trust boundary. Records are not cryptographically authenticated; checks catch accidents and inconsistent records, not a hostile process with your permissions.
- The parent's state is trusted as the accepted record. Preview verifies Git objects, the schema and Git's recorded blob, not that the original action did the right thing.
- No arbitrary stage graph mapping, partial stage completion, history replay, context changes or multi-checkpoint merge. Reused evidence must be JSON and at most 1 MiB, and the schema must match the parent's exactly.
- `awaiting_approval` parents are refused rather than carried over.

## Procedure: Magic study (illustrative; not a recorded run)

This shows how an operator would apply the feature to a study like the interrupted `magic-optimization-openai-run-v2`. It is a procedure. It has not been run against that study, and no successful rerun is implied. See [observed autonomy gaps](../implementation/autonomy-gaps.md).

In that study the collection script failed after preparing assignments, and the prepared runs were created *inside the failed action*, so they were never accepted. A continuation can reuse only work accepted before the stop, such as an accepted preparation stage that wrote a structured plan. Prepared trials produced by the failed action are external effects: reconcile them (for example by checking the native database) and decide what the revised collection stage should do, rather than assuming they were reused.

1. Confirm the parent has stopped, no process holds its lock, and its action processes have exited. If it is `running` or `preparing`, reset it only after reconciling effects.
2. Inspect its `status`: note `accepted_commit`, `stage` and the stage that produced the checkpoint. Reconcile any external effects of actions after that checkpoint.
3. Author the revised workflow (a corrected collection path with the intended supervisor, fixer and retry handoffs) and add a `[continuation]` contract whose `source_stage` is the accepted preparation stage, whose `schema` equals that stage's output schema and whose `target_stage` is the new collection stage. Run `simon-says validate --report` and a scenario test.
4. Run `continue preview` and read the reused evidence, the actions that will run again and the parent actions it does not reconcile.
5. Run `continue create` with the previewed values and the explicit reason, then `status`, `trace` and `resume`.
6. The new run needs its own approvals and produces its own results. Compare conclusions only to evidence it produced; the interrupted study still has no recorded conclusion.
