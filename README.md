# Simon Says

Simon Says runs local workflows one stage at a time. A TOML file defines which commands or models do the work, what they receive and produce, and where each stage can go next. Simon freezes the definition for each run, checks Git checkpoints, and records what happened. A stage can hand work directly to the next role or use a Reviewer and an Unblocker as needed.

Simon targets Linux and macOS. It uses Unix process groups and filesystem APIs. See [release notes and migration guidance](docs/releases/v0.3.0.md), [runtime limitations](docs/implementation/status.md) and the [MIT license](LICENSE).

## Install

Simon requires Git. With Rust and Cargo installed, run this command from any directory to install the latest release from [crates.io](https://crates.io/crates/simon-says).

```sh
cargo install simon-says
```

Run `simon-says --version` to verify the installation. If you see an older version, `command -v simon-says` shows which copy your shell uses. Cargo normally installs to `~/.cargo/bin`. Make sure that directory is on your PATH ahead of any older copy.

### Install without Rust

Download the archive for your machine and its matching `.sha256` file from [the v0.3.0 release](https://github.com/christopher-caldwell/simon_says/releases/tag/v0.3.0). In the download directory, run the block for your platform.

**Linux x86-64 (GNU)**

```sh
sha256sum -c simon-says-v0.3.0-x86_64-unknown-linux-gnu.tar.gz.sha256 &&
  tar -xzf simon-says-v0.3.0-x86_64-unknown-linux-gnu.tar.gz &&
  mkdir -p "$HOME/.local/bin" &&
  cp -i simon-says-v0.3.0-x86_64-unknown-linux-gnu/simon-says "$HOME/.local/bin/"
```

**macOS on Apple Silicon** (without Apple notarization)

```sh
shasum -a 256 -c simon-says-v0.3.0-aarch64-apple-darwin.tar.gz.sha256 &&
  tar -xzf simon-says-v0.3.0-aarch64-apple-darwin.tar.gz &&
  mkdir -p "$HOME/.local/bin" &&
  cp -i simon-says-v0.3.0-aarch64-apple-darwin/simon-says "$HOME/.local/bin/"
```

Run `~/.local/bin/simon-says --version` to verify the install. If `simon-says` is unavailable by name, add `export PATH="$HOME/.local/bin:$PATH"` to your shell profile and open a new terminal.

## Agent guidance

Simon includes an offline Markdown guide and one optional skill for Codex and Claude Code.

```sh
simon-says guide
```

The [index](docs/guide.md) lists commands by task. For example, `simon-says guide authoring` lists the authoring topics and `simon-says guide authoring gates` shows a working command gate. The guide runs offline without a project or a Simon source checkout.

To make the guide discoverable in both Codex and Claude Code, run

```sh
simon-says skills install both
```

Use `codex` or `claude` instead of `both` to choose one. The same [skill](skills/simon-says/SKILL.md) goes into `~/.agents/skills/simon-says/` for Codex and `~/.claude/skills/simon-says/` for Claude Code. It points to the guide in the `simon-says` executable on the agent’s PATH. Updating that executable updates the instructions.

Use `simon-says skills uninstall both` to remove the skill. Installation and removal leave modified skill files alone.

## Try it

Install any commands or provider CLIs your workflow uses. [Run the offline data report](docs/getting-started.md#run-the-data-report) with Git, Python 3 and the example files. It needs no model account.

Keep working projects, their inputs and their run directories outside this repository. The CLI is also the interface for [independently packaged adapters](docs/decisions/0007-optional-host-bridge.md).

For your own workflow, start with a clean Git checkout. Use a new run directory outside both the checkout and its Git common directory. The run directory's parent must already exist.

```sh
simon-says validate /path/to/workflow.toml
simon-says run /path/to/workflow.toml --project /path/to/project --run-dir /path/to/new-run
simon-says status /path/to/new-run
```

## Open a workspace in your browser

Run `simon-says ui` from a workspace root, or pass its path. The browser UI requires Python 3.11+ as `python3` on PATH. Use `simon-says --version` to check that you have 0.3.0 or later.

```text
my-project/
  simon.toml
  workflows/
    review/          # Git project with workflow.toml
    team-brief/      # Another independent Git project
```

Give `simon.toml` a display name.

```toml
[workspace]
label = "My project"
```

Use `workflows = "."` under `[workspace]` if the workflow projects already sit directly in the root. Simon looks one level deep at startup, ignores hidden and linked folders, and never searches parent directories. The inventory may be empty. Reopen after adding workflows or fixing a validation error.

```sh
simon-says ui
simon-says ui /path/to/my-project
simon-says ui /path/to/saved-run
```

Choose **New run**, select a trusted workflow, enter the task and choose **Start run**. Workflows execute programs with your user permissions. **Runs** shows this workspace’s recent launches. Select a step, inspect its history or use **Play** to replay recorded actions. **Answer and resume** submits a pending clarification and continues that run. **Review changes** shows the checkpoint before **Approve and continue**. Approval can immediately execute more work. Use the CLI for recovery and other operator decisions.

One or more saved run directories open read-only, without a workspace or host. Matching older launches in the standard Simon storage are also available read-only. No chat is needed. Simon prints a private loopback link and opens the browser unless you add `--no-open`. Keep the link private. Ctrl-C stops the viewer and leaves execution alone.

Runs live outside workflow projects under `~/Library/Application Support/Simon/workspaces/` on macOS or `~/.local/share/simon/workspaces/` on Linux. The canonical workspace path determines the storage key. Moving the workspace changes that key. Use **Run folder** to find a saved run before moving.

A compatible Smaller Talk bridge opened at the same root uses the same inventory and storage. You can attach a step from a browser launch without automatically sending its activity to chat. Launch from the connected panel for chat notifications and targeted chat replies. An explicit legacy bridge configuration still uses its own storage and routing.

### Viewer checks

Run `python3 -B ui/test_progress.py` and `node --test ui/test_graph.cjs ui/test_fan.cjs` from this checkout. The bridge’s `test_ui_workspace.py` exercises both modes with a temporary workspace.

## Write a workflow

Start with the [workflow authoring guide](docs/implementation/authoring-guide.md). It includes a complete offline example, a table of patterns and the checks to run before handing back a workflow.

To ask an agent to build one, replace the brackets in this request.

> Run `simon-says guide authoring` or use the supplied authoring guide. Build a reusable workflow in [folder] that takes [inputs] and produces [deliverable]. Success means [observable checks]. Keep [constraints] intact. Inspect existing tools and workflows first. Put changing questions and data in run inputs. Test the actual files offline, including a failure path. Return the files, evidence, limitations and exact command for a fresh run. Leave live execution to me.

- Pass a report directly between roles. [Report handoff example](examples/report-handoff/README.md)
- Have three models ask questions, run code, and answer from a CSV file. [CSV example](examples/csv-questions/README.md)
- Let a declared route dispatch a repair role and return to verification. [Model dispatch example](examples/model-dispatch/README.md)
- Investigate one question several times independently. [Offline investigations](examples/investigations/README.md)
- Coordinate workers on a single task. [Offline fan-out](examples/fanout-offline/README.md) · [Live team brief](examples/team-brief/README.md)

Check a workflow's routes and bounds with `simon-says validate workflow.toml --report`, and test its intended paths with scripted responses using `simon-says scenario scenario.toml` ([scenario tests](docs/implementation/authoring-guide.md#preflight-and-scenario-tests)). Scenarios run no providers, commands or Git.

## Inspect and recover a run

`status` shows the current stage, state, and Git checkpoints in JSON, including while an action is running. `trace RUN_DIR [--json]` adds the actual transitions, per-action evidence and the allowed next steps; `watch RUN_DIR` follows a run read-only; `cancel RUN_DIR --expected-action ID` asks the live controller to stop that action; `answer RUN_DIR --request ID --stdin` answers a role's pending clarification question before `resume` ([clarification](docs/design/clarification.md)). `fanout run` divides one unit among exactly N scoped workers with a coordinator, and `coord` lets group members message each other during work ([agent coordination](docs/design/agent-coordination.md)). Start there when a run stops. The [recovery guide](docs/design/recovery.md) explains when to resume, approve, reset, or recover an existing result.

Simon starts actions with your user permissions. Run workflows and commands you trust. Git checkpoints cover repository contents. Reconcile external effects such as API calls or database writes separately.
