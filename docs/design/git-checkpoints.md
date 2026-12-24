# Git checkpoints and artifact identity

**Accepted design direction:** Git remains the v0 checkpoint mechanism. This is a deliberate choice, not a temporary workaround.

## Why Git fits

Orchestrate already validates commit ancestry, clean source state, exact `HEAD`, and detached review worktrees. The Magic simulation exists in a repository. Storing generated outputs in versioned files provides a clear source/candidate/evidence record and supports deterministic recovery from many failed stages.

## Separate three concepts

- **Run baseline:** the starting commit before any stage runs.
- **Current candidate:** a mechanically validated Worker-produced commit, which may be pending Reviewer acceptance.
- **Accepted stage checkpoint:** the commit whose corresponding stage review/checks passed and from which the next stage is authorized.

The existing Build controller's `checkpoint_commit` advances after a valid Worker completion, even while review is pending. The new runtime should preserve that reliable mechanic but make candidate/accepted status *explicit* in its state model or clearly derive it from the pending gate. Avoid claiming “approved” merely because a commit exists.

## Proposed v0 sequence

1. At initialization require a clean Git-visible starting checkout. Record baseline commit, chosen run worktree/branch identity, and frozen template digest.
2. Worker runs within a controlled run worktree. Completed workers report a candidate commit descended from the valid starting commit and equal to the run worktree's `HEAD`, with no uncommitted tracked or nonignored work.
3. Check frozen project files at **that exact commit**. Output checks are authored as command gates.
4. Reviewer reads the exact candidate in a disposable detached worktree and cannot alter the artifact being assessed.
5. Reviewer `pass`: record stage accepted checkpoint and route to the next stage.
6. Reviewer `changes_required`: retain candidate and feedback, then route same-stage Worker for a descendant corrective commit.
7. Blocked or uncertain actions use documented [recovery semantics](recovery.md). No silent rewind of unrelated work.

## Worktree safety

**Proposed safe default:** use a dedicated run worktree/branch to prevent destructive resets in the user's ordinary working tree. Verify a detached review's ownership, and its clean state after a `pass`, `changes_required` or `retry`. Never `git reset --hard` or `git clean -fd` an arbitrary checkout passed without guarding ownership, run identity, and checkpoint ancestry.

This differs from some current Orchestrate Build details; the implementation team must explicitly decide whether to reuse the existing checkout policy for the first spike or introduce run worktrees immediately. Either approach must make reset consequences visible and be proven against real repos.

## Ignored files and unfinished work

Ignored dependencies and caches stay in managed checkouts, outside checkpoints. Reset keeps them, refuses while nonignored untracked files remain, and refuses a restore that would overwrite any file Git does not track. A blocked or clarifying Worker's uncommitted work stays in the run worktree without being accepted; an explicit reset discards its tracked changes. Edits in a Reviewer checkout after `pass` or `changes_required`, or a blocked or clarifying Reviewer or Unblocker checkout, stay there and are never merged.

## Outputs and large files

Artifacts meant to be reviewed or handed on are normal repository files whose exact content comes from the candidate commit. Do not silently stage secrets, huge binary caches, or intermediate model transcripts as product artifacts. Keep invocation logs and runtime metadata outside the product working tree; track references/digests in durable run state.

Ignored outputs are not part of the candidate, so a gate running in a fresh review checkout will not see them.

## Git's limit

Git does **not** roll back requests to external APIs, outgoing mail, SQL mutations, invoices, network-side effects, or arbitrary subprocess effects. A commit provides an exact filesystem checkpoint, not a transaction spanning the world. Mark templates that touch external systems as requiring separate retry/compensation analysis. For v0, guaranteed automatic replay is limited to Git-contained effects; uncertain external effects stop for human-directed recovery.
