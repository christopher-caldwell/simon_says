# Optional Smaller Talk bridge

Connect an existing Simon run to one existing chat. The adapter uses Python 3.9+ and the Simon CLI. Both applications work independently without it. No browser, model relay or network listener is required.

Start a trusted workflow externally. For a provider-free trial, use the [clarification example](../../examples/clarification/README.md) in a clean Git project containing its files at the root. Leave the planner waiting for an answer.

Follow [Smaller Talk's local extension setup](https://github.com/christopher-caldwell/smaller_talk/blob/main/docs/chat-extension.md) to find the chat ID and put this in the app data folder as `chat-extension.json`. Replace the paths and chat ID, then restart the app.

```json
{
  "id": "simon-local",
  "chat": "6f1d6c0e-0000-0000-0000-000000000000",
  "command": "/absolute/path/to/python3",
  "args": ["/absolute/path/to/integrations/smaller-talk/bridge.py",
           "--simon", "/absolute/path/to/simon-says",
           "--run", "Demo", "/absolute/path/to/run"]
}
```

Repeat `--run LABEL DIRECTORY` for more runs. Give each a distinct short label using ASCII letters, digits, dots, underscores or hyphens. Keep paths stable and use a fresh directory for each run. Only configure readable, trusted runs. A missing directory or failed status command interrupts this bridge until fixed. Remove the config and restart to disconnect. Already launched controllers continue independently.

**Replying authorizes execution to resume** with the recorded answer. The adapter polls every two seconds, forwards the reply over stdin and starts a guarded resume. An acknowledgment means Simon recorded the answer. Inspect Simon's status if execution fails or stalls. A replay can confirm an existing receipt without repeating work. Avoid answering the same request from another interface because the chat has no withdrawal operation.

Approval, recovery and initial launch stay in Simon. For the example, reply with `staging`, inspect the plan, then approve the exact checkpoint using Simon's trace guidance. Completion appears in the chat. Questions and answers are stored locally in both systems. The app starts extensions with a minimal environment and PATH of `/usr/bin:/bin`. Verify your workflow's tools and provider configuration are available before using automatic resume. The extension process runs with your user permissions.

Run the offline integration test from the repository root after building Simon. It creates a temporary Git project and checks restart, replay and separate approval.

```sh
python3 integrations/smaller-talk/test_bridge.py target/debug/simon-says
```
