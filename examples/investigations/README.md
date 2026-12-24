# Independent investigations

Four participants get the same Prep report, instructions and starting revision, each in its own worktree. `reconcile` receives one report per participant. No model is called.

```sh
git init -q proj && cp -r examples/investigations/. proj/ && git -C proj add . && git -C proj commit -qm base
simon-says run proj/workflow.toml --project proj --run-dir /tmp/inv-run
cat /tmp/inv-run/worktree/decision.json
```

See "Independent participants" in `docs/implementation/authoring-guide.md` for retry and recovery.
