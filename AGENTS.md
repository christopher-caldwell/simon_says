# Instructions for implementation agents

This repository contains an **early generic runtime**, not an accepted v0 release. See [implementation status](docs/implementation/status.md) for implemented behavior, trust boundaries and remaining work. Read [README.md](README.md), [scope](docs/scope.md), and [decision records](docs/decisions/README.md) before proposing changes.

## Principal objective

A stable Rust execution engine must run new model-authored workflows without requiring engine-code edits. A stage may dispatch its configured role directly to the next stage; review and unblocking are workflow choices. Preserve Orchestrate's durable Worker/Reviewer/Unblocker feedback and Git-checkpoint safety when those mechanisms are configured.

Keep the engine independent of specific hosts and working projects. Put host adapters in separate repositories. Keep domain workflows, their tools, operational data and run evidence with their owners. Examples here should be small, self-contained demonstrations of engine behavior.

## Reuse workflows with new inputs

The workflow defines the roles, their responsibilities, and the permitted handoffs. Treat it as reusable. Assume each run may have a different question and different supporting inputs. Provide those as run context and project input files, not as changes to the workflow or its role profiles.

Do not adjust a workflow because a new run has a different question, dataset, opponent, game count, or other task input. Change a workflow only when the user asks for that change. If an existing workflow cannot accept the requested input, report the specific limitation instead of silently changing the workflow. A role's job may include preparing the task's inputs; do not do that work yourself just to make the workflow seem ready.

Separate questions can use separate runs of the same workflow. For example, one Magic run investigates improvements to a deck. A later run uses its result and a new question about competitive opponents. The workflow stays the same; each run has its own input and saved state.

## Rules

- Treat `direction agreed` ADRs as user decisions. Treat `proposed` entries as recommendations to test, not settled authority.
- Preserve existing Orchestrate Build behavior until the generic prototype passes its own acceptance cases.
- Inspect real upstream repository source before implementing; this planning repo was grounded against Orchestrate `main` revision `281af897` on 2026-11-01 and may become stale.
- Do not substitute broad workflow-platform features for the narrow v0 requirements.
- Do not allow a Worker/Reviewer to change transition authority by prompt, free-form text, or in-flight template edits.
- Treat named roles and profiles as workflow-authored. Reviewers may select only a frozen declared route; preserve durable transition bounds, review identity and approval binding. Do not hard-code Magic or Fixer dispatch in the controller.
- Do not present a Git reset as equivalent to undoing external side effects.
- Require mechanical evidence before advancing and independent domain review where declared.
- Keep reusable template syntax, test fixtures, docs, and acceptance criteria synchronized.
- Run tests and report exactly what was executed and any limitations.

## Starting work

Follow [implementation plan](docs/implementation/plan.md). First characterize the current Build controller and regression tests. Only then stabilize the template schema and create new runtime code. Use [acceptance matrix](docs/implementation/acceptance.md) as the definition of done.

## Bound development storage

The November 2026 audit found about 101 GiB in the surrounding Simon development workspace, including approximately 66.69 GiB across 51 target/preserved-target directories. Repeated trial runs created separate action scratch, candidate runtimes, build targets and project checkouts. `scratch_env` paths are intentionally unique per action; do not assume a later action can reuse the same target.

- Use this ordinary repository and reuse existing workflows and inputs. Create a new checkout, worktree, run or runtime only when its isolation or new state is necessary; do not multiply experimental copies for routine inspection.
- Before builds or multi-action trials, estimate aggregate storage and measure free space. Use a compatible existing target only when it does not defeat test isolation, provenance, or concurrency safety. Keep large generated run data outside iCloud-synced directories when the supported workflow permits.
- Track each task-created run and its scratch/build paths. Once a run is complete and dependencies are checked, remove only disposable build intermediates and task-owned scratch; retain Git commits and dirty work, run state, logs, receipts, checkpoints, outputs and binaries still needed by active or resumable workflows. Never remove a worktree without checking its changes and references. Report remaining large paths.
