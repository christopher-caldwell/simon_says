Choose the command that matches your task. Each prints Markdown for this version of Simon. Use `simon-says COMMAND --help` for exact flags.

| Command | What you'll find |
| --- | --- |
| `simon-says guide authoring` | Create or edit a workflow. Start with a request, then choose a focused reference or example. |
| `simon-says guide authoring example` | Build and test a complete one-stage workflow without calling a model. |
| `simon-says guide authoring participants` | Give independent agents the same input and collect their reports separately. |
| `simon-says guide fanout` | Split work among cooperating workers and configure their coordinator. |
| `simon-says guide testing` | Validate a definition, check routes with scenarios and test agents with fixtures. |
| `simon-says guide execution` | Launch an existing workflow with new inputs, check status and follow progress. |
| `simon-says guide conversation` | Discuss or answer a question, resume a session or request a targeted revision. |
| `simon-says guide approval` | Inspect and approve a reviewed commit or individual and grouped submissions. |
| `simon-says guide recovery` | Identify a stop reason, reconcile interrupted actions and choose a safe next command. |
| `simon-says guide continuation` | Carry accepted work into a new run with a revised workflow. |

Reuse the workflow when only the task or data changes. Put the new request in run context and supply inputs in the project. For an existing run, start with `simon-says trace RUN_DIR` before taking action.

Run `simon-says ui` from a workspace with `simon.toml` and `workflows/` to start and follow workflows in a local browser (Python 3.11+). Pass a saved run directory for read-only viewing. Use `--no-open` to print the private link only.

Simon tracks execution and Git checkpoints. Workflow authors define acceptance criteria and the gates that check them.
