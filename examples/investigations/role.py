"""Offline stand-in for the investigation roles."""
import json, os, pathlib, sys

role = sys.argv[1]
packet = json.loads(pathlib.Path(os.environ["SIMON_PACKET"]).read_text())
if role == "prep":
    report = "Ticket: " + pathlib.Path("ticket.txt").read_text().strip()
elif role == "reconcile":
    submitted = packet["last_transition"]["submissions"]
    pathlib.Path("decision.json").write_text(json.dumps(submitted, indent=2) + "\n")
    report = f"Received {len(submitted)} reports."
else:
    # Each participant has its own checkout, so they can all use this name.
    pathlib.Path("notes.txt").write_text(packet["last_transition"]["report"] + "\n")
    report = f"{role} finding from {packet['run_id']}"
print(json.dumps({"action_id": packet["action_id"], "outcome": "complete", "report": report}))
