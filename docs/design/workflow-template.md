# Workflow template contract

**Status:** illustrative v0 format proposal, NOT finalized parser syntax. The implementation phase must stabilize the schema and test it before claiming compatibility.

## Distinct objects

- **Template:** reusable ordered, named stage graph and role definitions; checked in or created by a model; versioned.
- **Run:** one invocation of a template against a specific repository baseline and declared inputs; stateful and immutable in identity.
- **Stage:** one domain task with its contract and accepted transition.
- **Gate:** an action within a stage (Worker → mechanical checks → Reviewer, or deterministic verification).
- **Action:** one concrete, uniquely identified role/command invocation with recorded inputs and response.

## Proposed minimal TOML example

```toml
schema_version = 1
name = "deck-simulation"
start = "simulate"

[roles.simulator]
kind = "command"
argv = ["./scripts/simulate"]

[roles.analyst]
kind = "agent"
adapter = "codex"
effort = "high"
profile = "agents/analyst.md"

[roles.reviewer]
kind = "agent"
adapter = "codex"
effort = "medium"
profile = "agents/reviewer.md"

[roles.unblocker]
kind = "agent"
adapter = "codex"
effort = "high"
profile = "agents/unblocker.md"

[stages.simulate]
worker = "simulator"
reviewer = "reviewer"
unblocker = "unblocker"
instructions = "stages/simulate.md"
on_pass = "analyze"
max_review_cycles = 3

[stages.analyze]
worker = "analyst"
reviewer = "reviewer"
unblocker = "unblocker"
instructions = "stages/analyze.md"
on_pass = "complete"
max_review_cycles = 3
```

This example assumes a command adapter that returns the standard action envelope; Simon can checkpoint the resulting work. Simple shell scripts may need a thin adapter script. The domain-specific scripts are existing user-owned tools, not engine code.

## Stage semantics

V0 supports unique named stages and an explicit `on_pass` destination (another stage or reserved `complete`). A stage may also declare route labels mapped to destinations. Without a Reviewer, the Worker selects a label. With a Reviewer, the Reviewer selects by default, or `route_selector = "worker"` lets the Worker select one subject to review. The controller resolves the declared label. Named routes or cycles require a finite `max_stage_transitions`. Built-in bounded `changes_required → same Worker` and `blocked → Unblocker → originating gate` routes remain separate. A stop is represented by durable run status, not a guessed route. Arbitrary condition expressions, nested graphs and parallel branches remain out of scope. See [ADR-0006](../decisions/0006-workflow-defined-role-routing.md).

Reviewers and Unblockers are optional. A direct stage passes its result to the next configured role. The controller does not check what a role produces; checks and judgment belong to the configured roles, including command gates.

The action protocol has three fixed gate types (`worker`, `reviewer`, `unblocker`); these are not a fixed catalog of domain roles. Each workflow defines its own named roles, profiles, models, and stage assignments. A named role such as a simulator, investigator, or fixer can be assigned to a stage, and declared routes determine which stage runs next.

An agent role may set `session` to `always_fresh` (default) or `resume_when_possible`. A stage may replace `worker` with a `participants` table (ID to role). All are required, and it takes only `instructions`, `on_pass`, `max_attempts` and `approval` (`group` or `individual`; omitted advances automatically). See [independent participants](../implementation/authoring-guide.md#independent-participants).

## Preflight validation

Reject before launch:

- Invalid schema version, unknown mandatory keys, duplicate stage/role names, invalid identifiers.
- Missing entry stage; unknown targets; unreachable stages; no route to completion; unbounded conditional routes or cycles.
- Missing instructions or profiles.
- The removed `inputs`, `protected_inputs`, `outputs`, `output_schema` or continuation `schema` fields.
- A reference escaping the workflow/template/run root, untrusted symlinks in authoritative paths, or absolute paths when the policy requires relative paths.
- Unsupported provider/model/effort combination where the adapter can detect it; other provider failures are reported at invocation.
- A stage without a Worker, or a declared Reviewer or Unblocker that does not exist.
- Missing limits or impossible bounds for retries/corrections.
- An inconsistent or dirty source baseline as defined by [Git checkpoint rules](git-checkpoints.md).

## Model-authored data contract

A model names its files and states acceptance criteria in Markdown instructions. To enforce them it authors a command gate. The engine checks action identity, commit provenance, frozen files and declared routes. It does **not** interpret words such as “the simulation is statistically reliable”.

File globbing, large binary artifacts, datasets outside Git, and references to remote object stores are outside the first proof unless specifically required by the Magic pipeline.

## Transition table (v0)

| Gate | Valid result | Next action |
| --- | --- | --- |
| Worker | `complete` | Validate candidate, then Review/verify |
| Worker | `blocked` | Invoke bounded Unblocker |
| Reviewer | `pass` | Accept stage; follow `on_pass` or the declared label selected by the Reviewer |
| Reviewer | `changes_required` | Same stage Worker with feedback |
| Reviewer | `blocked` | Invoke bounded Unblocker |
| Unblocker | `retry` | Requeue originating gate with context |
| Unblocker | `blocked` | Durable stop |
| Any | malformed/protocol error | Durable reset-required stop |

No arbitrary “next_stage” field in an agent result. A passing Reviewer may select a route label declared at authoring time; it cannot supply a destination or change the frozen map.

## Template version identity

Store schema version, template bytes/hash, referenced file digests, stage-role assignment, and the source baseline. A run either uses an immutable copy of all references or checks a manifest of their exact bytes on every resume. **Preferred v0:** snapshot the complete authoritative definition before the first action, then use only that snapshot for the active run; edits to the reusable template affect only future runs.
