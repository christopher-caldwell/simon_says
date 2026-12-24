"""Command gate for the observation and repair files."""
import json, os, pathlib, subprocess

packet = json.loads(pathlib.Path(os.environ["SIMON_PACKET"]).read_text())


def git(*args):
    return subprocess.check_output(["git", *args], text=True)


def committed(path):
    """The submitted file, read from the candidate commit."""
    return git("show", f"HEAD:{path}")


def unchanged(path):
    """The file still matches the checkpoint this stage started from."""
    return git("show", f'{packet["baseline_commit"]}:{path}') == committed(path)


def text(value):
    return isinstance(value, str) and bool(value)

FAILURE = f'{packet["stage"]}: match the matching .schema.json; a repair must leave simulation.json unchanged'


def check(stage):
    if stage == "observe":
        value = json.loads(committed("simulation.json"))
        return (set(value) == {"issue", "attempt", "observed_value"} and type(value["issue"]) is bool
                and type(value["attempt"]) is int and value["attempt"] >= 1
                and type(value["observed_value"]) is int)
    value = json.loads(committed("repair.json"))
    return (set(value) == {"issue_observed", "repair_attempt", "fix_applied"} and value["issue_observed"] is True
            and type(value["repair_attempt"]) is int and value["repair_attempt"] >= 1
            and type(value["fix_applied"]) is bool and unchanged("simulation.json"))


try:
    ok = check(packet["stage"])
except (OSError, ValueError, TypeError, KeyError, subprocess.CalledProcessError):
    ok = False
print(json.dumps({"action_id": packet["action_id"], "outcome": "pass" if ok else "changes_required",
                  "report": "checked" if ok else FAILURE,
                  "candidate_commit": None, "inspected_commit": git("rev-parse", "HEAD").strip()}))
