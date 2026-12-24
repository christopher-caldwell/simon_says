"""Assemble only the checked sections returned by the fan-out group."""
import json
import os
from pathlib import Path
import subprocess
import sys


def sections():
    result = json.loads(Path("fanout.json").read_text())
    members = result["members"]
    if [m["member"] for m in members] != [f"w{i+1}" for i in range(result["workers"])]:
        raise ValueError("Expected one section for each numbered assignment")
    for member in members:
        filename = member["member"] + ".md"
        if [c["path"] for c in member["changed"]] != [filename]:
            raise ValueError(f"Expected just {filename} for this assignment")
        body = Path(filename).read_text(encoding="utf-8").strip()
        if not body or len(body.encode()) > 6000 or "\0" in body:
            raise ValueError(f"Empty, oversized or invalid section in {filename}")
        yield f"## {member['member'].upper()} · {member.get('result') or 'Findings'}\n\n{body}"


if __name__ == "__main__":
    report = "\n\n".join(sections())
    if "--check" not in sys.argv:
        packet = json.loads(Path(os.environ["SIMON_PACKET"]).read_text())
        Path("research.md").write_text("# Team brief\n\n" + report + "\n")
        # Fails if an ignore rule would leave the deliverable out of the checkpoint.
        subprocess.run(["git", "add", "--", "research.md"], check=True, stdout=sys.stderr)
        print(json.dumps(dict(action_id=packet["action_id"], outcome="complete",
                              report="Combined the checked sections in research.md.")))
