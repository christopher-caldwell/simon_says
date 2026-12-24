# Scripted agents

Runs the `draft` stage with no model: the Worker writes `result.json`, the Reviewer asks for changes, the Worker corrects it, the Reviewer passes, and the `check.py` command gate checks the file. The workflow is unchanged from a live run.

```sh
git init -q proj && cp -r examples/agent-fixtures/. proj/ && git -C proj add . && git -C proj commit -qm base
simon-says run proj/workflow.toml --project proj --run-dir /tmp/af-run --agent-fixtures proj/fixtures.json
simon-says trace /tmp/af-run
```

`max_attempts = 2` in the workflow allows exactly these two Worker dispatches; a third is refused before it starts. See "Run a workflow against scripted agents" in `docs/implementation/authoring-guide.md`.
