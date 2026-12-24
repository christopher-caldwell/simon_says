"""Command gate for the three stage files."""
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

FAILURE = f'{packet["stage"]}: match the matching .schema.json and leave earlier stage files unchanged'
SHAPES = {
    "questions": ("questions.json", "questions", ("id", "question"), ()),
    "gather": ("evidence.json", "findings", ("question_id", "code", "result"), ("questions.json",)),
    "analyze": ("answers.json", "answers", ("question_id", "answer"), ("questions.json", "evidence.json")),
}


def check(stage):
    path, key, fields, earlier = SHAPES[stage]
    value = json.loads(committed(path))
    return (set(value) == {key} and isinstance(value[key], list) and len(value[key]) >= 2
            and all(set(item) == set(fields) and all(text(item[f]) for f in fields) for item in value[key])
            and all(unchanged(name) for name in earlier))


try:
    ok = check(packet["stage"])
except (OSError, ValueError, TypeError, KeyError, subprocess.CalledProcessError):
    ok = False
print(json.dumps({"action_id": packet["action_id"], "outcome": "pass" if ok else "changes_required",
                  "report": "checked" if ok else FAILURE,
                  "candidate_commit": None, "inspected_commit": git("rev-parse", "HEAD").strip()}))
