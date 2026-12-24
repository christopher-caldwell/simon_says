# Simon Says

Simon Says runs local workflows one stage at a time. A TOML file defines which commands or models do the work, what they receive and produce, and where each stage can go next. Simon freezes the definition for each run, checks Git checkpoints, and records what happened. A stage can hand work directly to the next role or use a Reviewer and an Unblocker as needed.

Simon targets Linux and macOS. It uses Unix process groups and filesystem APIs. See [release notes and migration guidance](docs/releases/v0.1.0.md), [runtime limitations](docs/implementation/status.md) and the [MIT license](LICENSE).

## Install

Simon needs Git. If you have Rust and Cargo, install the tagged release from any directory with one command.

```sh
cargo install --locked --git https://github.com/christopher-caldwell/simon_says.git --tag v0.1.0 simon-says
```

Run `simon-says --version` to check for `simon-says 0.1.0`. If you see an older version, `command -v simon-says` shows which copy your shell uses. Cargo normally installs to `~/.cargo/bin`. Make sure that directory is on your PATH ahead of any older copy.

### Install without Rust

Download the archive for your machine and its matching `.sha256` file from [the v0.1.0 release](https://github.com/christopher-caldwell/simon_says/releases/tag/v0.1.0). In the download directory, run the block for your platform.

**Linux x86-64 (GNU)**

```sh
sha256sum -c simon-says-v0.1.0-x86_64-unknown-linux-gnu.tar.gz.sha256 &&
  tar -xzf simon-says-v0.1.0-x86_64-unknown-linux-gnu.tar.gz &&
  mkdir -p "$HOME/.local/bin" &&
  cp -i simon-says-v0.1.0-x86_64-unknown-linux-gnu/simon-says "$HOME/.local/bin/"
```

**macOS on Apple Silicon** (without Apple notarization)

```sh
shasum -a 256 -c simon-says-v0.1.0-aarch64-apple-darwin.tar.gz.sha256 &&
  tar -xzf simon-says-v0.1.0-aarch64-apple-darwin.tar.gz &&
  mkdir -p "$HOME/.local/bin" &&
  cp -i simon-says-v0.1.0-aarch64-apple-darwin/simon-says "$HOME/.local/bin/"
```

Run `~/.local/bin/simon-says --version` to verify the install. If `simon-says` is unavailable by name, add `export PATH="$HOME/.local/bin:$PATH"` to your shell profile and open a new terminal.

Install any commands or provider CLIs your workflow uses. The examples below use a source checkout.

Keep working projects, their inputs and their run directories outside this repository. The CLI is also the interface for [independently packaged adapters](docs/decisions/0007-optional-host-bridge.md).

## Try it

Run the included data report with Rust, Git, and Python 3. It needs no model account or separate project. [Getting started](docs/getting-started.md#run-the-data-report)

For your own workflow, start with a clean Git checkout. Use a new run directory outside both the checkout and its Git common directory. The run directory's parent must already exist.

```sh
cargo run --locked -- validate /path/to/workflow.toml
cargo run --locked -- run /path/to/workflow.toml --project /path/to/project --run-dir /path/to/new-run
cargo run --locked -- status /path/to/new-run
```

## Write a workflow

Start with the [workflow authoring guide](docs/implementation/authoring-guide.md). It includes a complete offline example, a table of patterns and the checks to run before handing back a workflow.

To ask an agent to build one, give it access to this repository and replace the brackets in this request.

> Read Simon's `docs/implementation/authoring-guide.md`. Build a reusable workflow in [folder] that takes [inputs] and produces [deliverable]. Success means [observable checks]. Keep [constraints] intact. Inspect existing tools and workflows first. Put changing questions and data in run inputs. Test the actual files offline, including a failure path. Return the files, evidence, limitations and exact command for a fresh run. Leave live execution to me.

- Pass a report directly between roles. [Report handoff example](examples/report-handoff/README.md)
- Have three models ask questions, run code, and answer from a CSV file. [CSV example](examples/csv-questions/README.md)
- Let a declared route dispatch a repair role and return to verification. [Model dispatch example](examples/model-dispatch/README.md)
- Investigate one question several times independently. [Offline investigations](examples/investigations/README.md)
- Coordinate workers on a single task. [Offline fan-out](examples/fanout-offline/README.md) · [Live team brief](examples/team-brief/README.md)

Check a workflow's routes and bounds with `simon-says validate workflow.toml --report`, and test its intended paths with scripted responses using `simon-says scenario scenario.toml` ([scenario tests](docs/implementation/authoring-guide.md#preflight-and-scenario-tests)). Scenarios run no providers, commands or Git.

## Inspect and recover a run

`status` shows the current stage, state, and Git checkpoints in JSON, including while an action is running. `trace RUN_DIR [--json]` adds the actual transitions, per-action evidence and the allowed next steps; `watch RUN_DIR` follows a run read-only; `cancel RUN_DIR --expected-action ID` asks the live controller to stop that action; `answer RUN_DIR --request ID --stdin` answers a role's pending clarification question before `resume` ([clarification](docs/design/clarification.md)). `fanout run` divides one unit among exactly N scoped workers with a coordinator, and `coord` lets group members message each other during work ([agent coordination](docs/design/agent-coordination.md)). Start there when a run stops. The [recovery guide](docs/design/recovery.md) explains when to resume, approve, reset, or recover an existing result.

Simon starts actions with your user permissions. Run workflows and commands you trust. Git checkpoints cover repository contents. Reconcile external effects such as API calls or database writes separately.
