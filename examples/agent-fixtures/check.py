"""Command gate: block unless result.json is exactly one nonempty summary."""
import json, os, pathlib, subprocess

packet = json.loads(pathlib.Path(os.environ["SIMON_PACKET"]).read_text())
try:
    # Read the committed file: an ignored or uncommitted one is not part of the result.
    result = json.loads(subprocess.check_output(["git", "show", "HEAD:result.json"]))
    ok = set(result) == {"summary"} and isinstance(result["summary"], str) and bool(result["summary"])
except (ValueError, TypeError, subprocess.CalledProcessError):
    ok = False
print(json.dumps({"action_id": packet["action_id"], "outcome": "complete" if ok else "blocked",
                  "report": "result.json checked" if ok else "result.json must be {\"summary\": nonempty text}"}))
