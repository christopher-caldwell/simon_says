# ADR-0002: Keep Git checkpoints in v0

**Status:** direction agreed, 2026-11-01.

## Context

The initial proposal questioned whether non-engineering tasks require a new artifact checkpoint substrate. The user explicitly prefers continuing to use Git, and the motivating simulation is in a Git repository.

## Decision

Use Git commits as the source of exact candidate and accepted stage snapshots for v0. The runner validates commit identity, clean worktree, ancestry, and declared output evidence. Git's familiar review/reset behavior is preferable to inventing another checkpoint system before proving need.

## Consequences

Explicitly model the difference between a mechanically valid candidate commit and a Reviewer-accepted stage. Design separate handling for execution logs not intended as product files. No automatic rollback of external side effects is implied. Worktree/branch protection remains an implementation decision.

## Amendment: completion and workspaces

The Git decision above stands. Two parts of its wording no longer apply to new runs.

- The runner no longer validates declared output evidence. A role completes through its report, which may be empty. Workflows that need a mechanical check use a command gate that selects a declared route. Stage `inputs`, `protected_inputs`, `outputs`, `output_schema` and continuation `schema` are rejected when a run is created; runs frozen earlier keep enforcing theirs.
- A clean worktree means no uncommitted tracked or nonignored files. Ignored dependencies and caches stay in the checkout, outside checkpoints. Reset keeps them and refuses a restore that would overwrite a file Git does not track. Unfinished work from a blocked or clarifying Worker stays in the checkout without being accepted.

## Detail

See [Git checkpoint design](../design/git-checkpoints.md).
