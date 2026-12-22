# Offline fan-out

A minimal workflow: one parent stage runs `simon-says fanout run`. Deterministic scripts replace models, so no provider is used.

- `workflow.toml` – parent; `fanout.toml` – coordinator role name, bounds, combined-candidate check; `child.toml` – the worker workflow every member runs.
- `fanout-input.json` – per-run `workers` and `peers` (change these, not the workflow).
- `coordinator.py` plans `w1..wN` with one `area-i/` each and answers from the plan. `child_worker.py`: `w1` serves a peer question, `w2` edits locally then asks (`w1` if peers are on, else the coordinator) and writes the answer into its result, `w3` asks the coordinator who owns a shared fixture. `verify.py` checks the combined result.
- `scenario.json` selects failure fixtures used by `tests/fanout.rs`: `overlap`, `wrong_count`, `duplicate`, `authority`, `reserved`, `out_of_scope`, `fail`, `incompatible`, `hang`, `peer_blocked`.

From the Simon repository root, run `cargo test --locked --test fanout` for the automated scenarios. To inspect a run yourself, use a fresh local project and an external run directory. These commands use only the deterministic scripts.

```sh
cargo build --locked
export PATH="$PWD/target/debug:$PATH"
demo=$(mktemp -d)
cp -R examples/fanout-offline "$demo/project"
cd "$demo/project"
git init -q
git add .
git -c user.name=Demo -c user.email=demo@example.invalid commit -qm "Offline fan-out"
printf '%s' 'Build the three-part pipeline.' > "$demo/task.md"
simon-says run workflow.toml --project . --run-dir "$demo/run" --context "$demo/task.md"
simon-says coord inspect --group-dir "$demo/run/groups/fan-v0"
```

The parent’s accepted `fanout.json` lists the child commits, reports and changed paths. See the [coordination guide](../../docs/design/agent-coordination.md) for provider setup, communication during work and recovery.
