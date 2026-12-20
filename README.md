# Simon Says

Simon Says runs local workflows one stage at a time. A TOML file defines which commands or models do the work, what they receive and produce, and where each stage can go next. Simon freezes the definition for each run, checks Git checkpoints and declared outputs, and records what happened. A stage can hand work directly to the next role or use a Reviewer and an Unblocker as needed.

Simon currently supports macOS. This is an early runtime with open v0 acceptance work. [Implementation status](docs/implementation/status.md)

[Optional chat integration](integrations/smaller-talk/guide.md) · [Workspace setup](integrations/smaller-talk/README.md) · [Experiments and limitations](integrations/smaller-talk/evidence.md)

## Try it

Run the included data report with Rust, Git, and Python 3. It needs no model account or separate project. [Getting started](docs/getting-started.md#run-the-data-report)

For your own workflow, start with a clean Git checkout. Use a new run directory outside both the checkout and its Git common directory. The run directory's parent must already exist.

```sh
cargo run --locked -- validate /path/to/workflow.toml
cargo run --locked -- run /path/to/workflow.toml --project /path/to/project --run-dir /path/to/new-run
cargo run --locked -- status /path/to/new-run
```

## Write a workflow

- Pass a report directly between roles. [Report handoff example](examples/report-handoff/README.md)
- Have three models ask questions, run code, and answer from a CSV file. [CSV example](examples/csv-questions/README.md)
- Let a declared route dispatch a repair role and return to verification. [Model dispatch example](examples/model-dispatch/README.md)
- Use your own simulator and deck data with the Magic study template. [Magic example](examples/magic-study/README.md)

Check a workflow's routes and bounds with `simon-says validate workflow.toml --report`, and test its intended paths with scripted responses using `simon-says scenario scenario.toml` ([scenario tests](docs/implementation/authoring-guide.md#preflight-and-scenario-tests)). Scenarios run no providers, commands or Git.

For the TOML fields, action responses, and checkpoint rules, see the [workflow authoring guide](docs/implementation/authoring-guide.md).

## Inspect and recover a run

`status` shows the current stage, state, and Git checkpoints in JSON, including while an action is running. `trace RUN_DIR [--json]` adds the actual transitions, per-action evidence and the allowed next steps; `watch RUN_DIR` follows a run read-only; `cancel RUN_DIR --expected-action ID` asks the live controller to stop that action; `answer RUN_DIR --request ID --stdin` answers a role's pending clarification question before `resume` ([clarification](docs/design/clarification.md)). Start there when a run stops. The [recovery guide](docs/design/recovery.md) explains when to resume, approve, reset, or recover an existing result.

Simon starts actions with your user permissions. Run workflows and commands you trust. Git checkpoints cover repository contents. Reconcile external effects such as API calls or database writes separately.
