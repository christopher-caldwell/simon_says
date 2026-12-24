# Getting started with Simon Says

## Install Simon

On Linux or macOS, install Git. With Rust and Cargo installed, run this command from any directory to install Simon from [crates.io](https://crates.io/crates/simon-says).

```sh
cargo install simon-says
```

You can also [install a prebuilt binary](../README.md#install-without-rust). Run `simon-says --version` to confirm your shell can find Simon. If you already have a workflow, skip to [Run your own workflow](#run-your-own-workflow).

## Run the data report

This offline example needs Python 3 and the files in [examples/data-report](../examples/data-report/). Cargo installs the CLI separately from the examples. If you don’t have a checkout, [download the v0.2.0 source archive](https://github.com/christopher-caldwell/simon_says/archive/refs/tags/v0.2.0.zip) and extract it.

Run this block from the directory containing `examples/`. It creates a temporary Git project with three sample measurements. A Python Worker validates the input and writes a summary in two stages. A separate Reviewer checks each candidate commit. The example makes no model calls.

```sh
(
  set -e
  demo_dir=$(mktemp -d /tmp/simon-says-demo.XXXXXXXX)
  project="$demo_dir/project"
  run_dir="$demo_dir/run"

  mkdir "$project"
  cp examples/data-report/*.md examples/data-report/*.json \
    examples/data-report/*.py examples/data-report/workflow.toml "$project/"
  git -C "$project" init -q
  git -C "$project" config user.name "Simon Says Demo"
  git -C "$project" config user.email "simon-demo@example.invalid"
  git -C "$project" add .
  git -C "$project" -c commit.gpgsign=false commit -qm "Add sample data workflow"

  simon-says validate "$project/workflow.toml"
  simon-says run "$project/workflow.toml" --project "$project" --run-dir "$run_dir"
  simon-says status "$run_dir"
  cat "$run_dir/worktree/summary.json"
  printf 'Demo files: %s\n' "$demo_dir"
)
```

Look for `"status": "complete"` in the JSON and a mean of `7.0` in `summary.json`. Simon writes the results in the run's `worktree/`. The original demo checkout in `project/` stays at its starting commit. The run directory also holds the frozen workflow in `snapshot.json` and the action logs under `actions/`.

## Read the workflow

Open [the data report's `workflow.toml`](../examples/data-report/workflow.toml). `start = "validate"` selects the first stage. Each stage names its Worker and can also name a Reviewer and an Unblocker. The first stage reads `input.json` and writes `validation.json`. Its `on_pass` leads to the report stage, which reads that file and writes `summary.json`. The report stage's `on_pass = "complete"` ends the run.

Paths to profiles and instructions are relative to `workflow.toml`. Project files are relative to the Git project root. Simon freezes the definition and its referenced files at the start. Use `frozen_project_files` for tracked project files that must stay fixed throughout the run.

When a stage has named `routes`, the role selecting the route returns a declared label in the top level `route` field. A stage with no Reviewer lets its Worker choose. A reviewed stage uses the Reviewer by default. Set `route_selector = "worker"` to let the Worker propose a route that the Reviewer must pass. Without named routes, Simon follows `on_pass` once the stage passes its required checks. [Workflow authoring guide](implementation/authoring-guide.md)

## Run your own workflow

Run `simon-says` from any directory. If a role uses a model, install and authenticate the provider CLI configured for that role. Commit the files the roles will read to a clean Git project.

```sh
simon-says validate /path/to/workflow.toml
simon-says run /path/to/workflow.toml --project /path/to/project \
  --run-dir /path/to/new-run --context /path/to/question.txt
simon-says status /path/to/new-run
```

Choose a new run directory outside the project checkout and its Git common directory. Its parent must already exist. `--context` is optional. Simon freezes the supplied task text and includes it in every role's action packet along with the role instructions and any prior handoff.

Reuse a workflow when only the question or input files change. Give each run its own context, committed inputs, and run directory. Change the workflow when you need different roles, steps, or routes.

## When a run pauses or stops

Start with `status`, or `trace` for the per-action history and next steps (`watch` follows a live run without touching it). It gives you the current stage, stop reason when available, and accepted checkpoint. Check the relevant action packet and logs under `actions/` before recovering a failed or interrupted run. [Recovery commands](design/recovery.md)

Simon verifies Git checkpoints and frozen files, not what a role produced. Use a command gate or a Reviewer when the result needs checking.

## More examples

- Ask and answer questions about a dataset using three model roles. [CSV questions and analysis](../examples/csv-questions/README.md)
- Normalize an expense file using a declared repair route and local Python commands. [Expense audit](../examples/data-dispatch/README.md)
- Split a task among workers with a coordinator. [Offline fan-out](../examples/fanout-offline/README.md)
