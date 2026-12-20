# ADR-0007 — Optional integration through a bridge

**Status** · User direction agreed for ownership and independence. Host APIs, launch UX, graph libraries and packaging remain implementation choices. Recorded 2026-12-19.

## Problem

A developer wants to reuse a bug workflow for many tickets, follow the work visually, discuss an ambiguous decision in an existing chat and reply to the exact role that asked. A model supervising every action adds cost and ambiguity about who controls progress. Tying execution to an open window makes closing a viewer dangerous. Reimplementing chat in each tool duplicates the most mature part of the host.

## Decision

Simon owns execution and durable evidence. A host owns its conversations, composer, permissions and native surfaces. **Only an optional adapter understands both contracts.** It may optimize for a particular host. It lives under [integrations](../../integrations/smaller-talk/README.md) today. Separate packaging is possible without changing this dependency rule.

```text
Host UI and storage  ← generic host protocols ← optional adapter → Simon CLI → Rust controller
                                                       ↓
                                              replaceable web view
```

Arrows show what the adapter depends on. Data travels both ways. The controller has no dependency on the adapter, a web server, a particular chat product or a running model session. The host has no workflow role types, route tables or checkpoint logic. A protocol change in either product should have a use outside this pairing.

| Owner | Owns | Must leave to others |
| --- | --- | --- |
| Workflow author | Entry role, tools, instructions, inputs, reports, review and permitted routes | Which ticket is supplied this time |
| Simon | Frozen context, action identity, gates, bounds, commits, questions, answers and transition authority | Chat identity, layout and message delivery |
| Host | User-selected project and chat, process lifecycle, draft storage, explicit sends and replies | Interpreting a route, approving work or inferring a target from prose |
| Adapter | Mapping configured workspaces, launch receipts and request IDs, translating operations, presenting evidence | Inventing accepted state or storing the only copy of an answer |
| Viewer | Selection, navigation, presentation and explicit user gestures | Keeping a run alive or inferring progress from animation |

## Consequences

- Starting work and talking to work are separate capabilities. A shell, panel or future conversational tool can call the same start operation. A chat can receive updates while no chat model is running.
- Discussion, a targeted answer and checkpoint approval have different effects. No text in a draft, transcript, report or diagram grants authority by itself.
- A task is freeform per-run input. A workflow can ask for clarification or produce a validated brief. A universal ticket schema, a second chatbot and provider-specific persistent sessions are unnecessary for this use case.
- Closing a viewer can end its helper. It must not cancel, approve, resume or roll back work. Reopening reconstructs a view from recorded state. Losing the optional adapter leaves the CLI usable.
- Independent packaging limits coupling. Local executables still run as the user. Protocol scoping is not an operating-system sandbox.

## How to challenge this decision

Remove the adapter and run a clarification entirely by CLI. Close the panel and answer in chat. Remove either example panel and use the other without rebuilding the host. Replace the renderer without changing a workflow, question ID or launch receipt. Trace a response back to its frozen role and visit without consulting chat text. A failure identifies a dependency to fix.

See the [integration handoff](../../integrations/smaller-talk/guide.md) for what has actually passed, the remaining binding gap and the next experiment. This decision does not promote an optional interface into the [v0 acceptance matrix](../implementation/acceptance.md).
