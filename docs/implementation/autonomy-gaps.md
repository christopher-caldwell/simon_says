# Autonomy: reassessment of the Magic study

Status: open. The intended product is a generic dispatcher driven by an authored
workflow. The workflow defines roles, their jobs, and allowed handoffs; models
perform those jobs. Rust invokes the configured roles, carries the recorded
context, validates the execution protocol, and applies configured transitions.
A supervisor is a role in this Magic workflow, not a built-in Simon Says role.

## What the Magic workflow actually configured

The OpenAI continuation workflow (`magic-optimization-openai-run-v2`) ran the
supervisor as a stage before a separate command-based collection stage. The
collection stage's Unblocker was a command explicitly configured to stop. It
had no configured handoff to the supervisor on failure. The analyzer could select
a declared route to the fixer, but that route occurred after collection, and
the repair stage ended the workflow rather than returning to collection.

Consequently, even if the collection command had returned a valid blocked
response, this definition would not have produced the requested loop in which
the supervisor responds to an error, routes work to a fixer, and continues the
study. That is a workflow design error. I compounded it by manually authoring
and starting two separate repair workflows instead of arranging the intended
handoffs in the study workflow.

## What failed in the run

- The Magic collection script raised a `KeyError` after preparing assignments
  and before starting games. This is a Magic workflow defect.
- Its blocked response included a field prohibited for a Worker. The
  controller rejected the envelope and stopped before invoking the configured
  Unblocker. That configured Unblocker would have stopped anyway; this run
  does not establish that Simon misrouted a valid failure.
- The run records 20 prepared CP3 runs and 1,000 pending trials, with zero
  attempts at inspection. Two subsequently launched repair workflows produced
  a reviewed script fix and a read-only reconciliation, but did not resume
  the study. No conclusion about deck optimization resulted.

## What the runtime supports now

A Worker can select a declared route directly when its stage has no Reviewer.
If the stage has a Reviewer, the Reviewer chooses by default. The workflow can
instead let the Worker propose a route, which takes effect once the Reviewer
passes that candidate. A valid `blocked` response can invoke the configured
Unblocker, whose role is to assess the blocker and request a bounded retry.

A model Worker gets one request to correct malformed JSON or supply a missing
required route on a valid completion. The action must still satisfy the response
protocol and checkpoint checks. A malformed response remains distinct from a
valid `blocked` outcome. [Recovery guide](../design/recovery.md)

The local repair fixtures exercise both direct and reviewed routing. The
interrupted Magic study above still lacks a result from one workflow that
observed the collection problem, dispatched the Fixer, and continued the same
study. The native game diagnostic covers a narrower case with a separate
baseline, repair, rebuild, and rerun. [Native game diagnostic](../../examples/magic-dynamic-game/README.md)

## Evidence

The following run directories are siblings of the `simon_says` checkout:

- `magic-optimization-openai-run-v2/worktree/continuation.toml`: configured
  roles, stages, and transitions. `state.json` records the stop at collection.
- `magic-optimization-openai-run-v2/actions/action-4/`: collection response and
  journal. The native database held the prepared trials and zero attempts at
  inspection.
- `magic-optimization-repair-run-v1/`: reviewed script repair at commit
  `ba16a08179494ccb643e7af4b7f79cbb146b6a92`.
- `magic-optimization-recovery-run-v1/`: reviewed read-only reconciliation at
  commit `62552dd61d5f5ecc9ebe1b62159e2d530d0b3242`.
