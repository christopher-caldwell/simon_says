# Documentation guide

To write a workflow or ask an agent to build one, start with the [authoring guide](implementation/authoring-guide.md). To run your first workflow, start with the [data report tutorial](getting-started.md). For an existing run, see the [recovery guide](design/recovery.md). The [implementation status](implementation/status.md) records what works today and what remains for v0 acceptance.

The planning documents cover the rest of the project.

1. [Vision](vision.md) describes the problem and intended outcome.
2. [Scope](scope.md) contains the normative v0 requirements and exclusions.
3. [Decision records](decisions/README.md) record agreed direction; open choices are marked as proposals, not retroactive user decisions.
4. [Design](design/architecture.md) and related documents specify a candidate technical approach.
5. [Implementation plan](implementation/plan.md) defines a safe development sequence; [acceptance](implementation/acceptance.md) defines what must be demonstrated.
6. [Open questions](implementation/open-questions.md) tracks choices not resolved by these documents.

## Background reading for engine contributors

Vision → Scope → Architecture → Template → Agents/contracts → Git → Recovery → Authoring → Implementation → Acceptance → Open questions → Example.

## Document map

- `design/` contains the proposed architecture, workflow design, the current recovery guide and [continuation](design/continuation.md) of a stopped run in a linked successor, operator [clarification](design/clarification.md), and [agent coordination and fan-out](design/agent-coordination.md).
- `implementation/`: work breakdown, acceptance, and deliberate unresolved issues.
- [Examples](../examples/) demonstrate reusable workflow mechanics with small, self-contained inputs.
- `decisions/`: short records separating accepted choices from recommended defaults.
- `references/`: facts and limitations of the existing tools, grounded in source links.

## Editing conventions

- Distinguish **accepted direction**, **proposed default**, and **deferred** behavior explicitly.
- Preserve the accepted goals while challenging assumptions with tests.
- Keep model-facing instructions separate from machine-enforced rules.
- Update scope, template specification, acceptance tests, and examples together when changing a behavior.
- Do not modify Orchestrate Build while validating the generic runner unless a change is proved non-regressive and expressly included in the implementation plan.
- Never make an external side-effect rollback or concurrency guarantee without implementation evidence.
