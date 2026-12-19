"""Deterministic workspace launch operation. Used by the chat bridge's callers.

    python3 workspace.py start --config workspace.json --id IDEMPOTENCY_ID --workflow KEY < task.txt

Prints one JSON object. Exit 0: started or replayed. 2: invalid input or config.
3: the ID was used with different input. 4: failed or uncertain launch (see "recovery").
The task is freeform UTF-8 on stdin and is passed only as Simon's --context file.
"""
import argparse
import fcntl
import hashlib
import json
import math
import os
from pathlib import Path
import re
import subprocess
import sys
import time

ID = re.compile(r"[A-Za-z0-9._:-]{1,128}")
KEY = re.compile(r"[A-Za-z0-9._-]{1,40}")
CHAT = re.compile(r"[0-9a-fA-F]{8}(?:-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12}")
MAX_TASK = 32 * 1024  # Simon's own --context limit
FIELDS = {"schema", "chat", "simon", "storage", "workflows"}


class Refused(Exception):
    def __init__(self, code, result, error, recovery=None):
        super().__init__(error)
        self.code, self.result, self.recovery = code, result, recovery


def _abs(value, what):
    if not isinstance(value, str) or not os.path.isabs(value):
        raise Refused(2, "invalid", f"{what} must be an absolute path")
    return Path(os.path.realpath(value))


def _inside(a, b):
    return a == b or b in a.parents


def load_config(path):
    """Read the trusted workspace config. Only its owner may be able to change it."""
    path = Path(path)
    try:
        info = path.stat()
        if info.st_uid != os.getuid() or info.st_mode & 0o022:
            raise Refused(2, "invalid", "config must be owned by you and not group/world writable")
        raw = json.loads(path.read_text("utf-8"))
    except (OSError, ValueError) as error:
        raise Refused(2, "invalid", f"cannot read config: {error}")
    if not isinstance(raw, dict) or set(raw) != FIELDS or raw["schema"] != 1:
        raise Refused(2, "invalid", "config needs exactly: " + ", ".join(sorted(FIELDS)) + " (schema 1)")
    if not isinstance(raw["chat"], str) or not CHAT.fullmatch(raw["chat"]):
        raise Refused(2, "invalid", "chat must be the existing Smaller Talk chat ID")
    simon = _abs(raw["simon"], "simon")
    if not (simon.is_file() and os.access(simon, os.X_OK)):
        raise Refused(2, "invalid", "simon must be an executable file")
    storage = _abs(raw["storage"], "storage")
    workflows = {}
    if not isinstance(raw["workflows"], dict) or not raw["workflows"]:
        raise Refused(2, "invalid", "workflows must map keys to template and project")
    for key, item in raw["workflows"].items():
        if not KEY.fullmatch(key) or not isinstance(item, dict) or set(item) != {"template", "project"}:
            raise Refused(2, "invalid", f"workflow {key!r} needs exactly template and project")
        template, project = _abs(item["template"], key + " template"), _abs(item["project"], key + " project")
        if not template.is_file() or not project.is_dir():
            raise Refused(2, "invalid", f"workflow {key!r}: template must be a file and project a directory")
        if _inside(storage, project) or _inside(project, storage) or _inside(template, storage):
            raise Refused(2, "invalid", f"storage must be outside workflow {key!r} project and template")
        workflows[key] = {"template": str(template), "project": str(project)}
    return {"chat": raw["chat"], "simon": simon, "storage": storage, "workflows": workflows}


def private_dir(path):
    path.mkdir(mode=0o700, exist_ok=True)
    info = path.stat()
    if info.st_uid != os.getuid() or info.st_mode & 0o077:
        raise Refused(2, "invalid", f"{path} must be private (owner-only, mode 0700)")
    return path


def launch_id(idem):
    return hashlib.sha256(idem.encode()).hexdigest()[:32]


def write_json(path, value):
    tmp = path.with_name(path.name + ".tmp")
    fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(fd, "w", encoding="utf-8") as file:
        json.dump(value, file, ensure_ascii=False, indent=1)
        file.flush()
        os.fsync(file.fileno())
    os.replace(tmp, path)


def read_json(path):
    try:
        return json.loads(path.read_text("utf-8"))
    except (OSError, ValueError):
        return None


def initialized(entry):
    state = read_json(entry / "run" / "state.json")
    return isinstance(state, dict) and "state" in state


def result(entry, request, replayed):
    return {"schema": 1, "result": "started", "replayed": replayed, "id": request["id"],
            "workflow": request["workflow"], "launch": entry.name, "run_dir": str(entry / "run")}


def start(config, idem, key, task, wait=30.0):
    if not math.isfinite(wait) or wait < 0:
        raise Refused(2, "invalid", "wait must be finite and nonnegative")
    if not ID.fullmatch(idem):
        raise Refused(2, "invalid", "id must be 1-128 of letters, digits . _ : -")
    if key not in config["workflows"]:
        raise Refused(2, "invalid", "unknown workflow key; configured: " + ", ".join(sorted(config["workflows"])))
    try:
        text = task.decode("utf-8")
    except UnicodeDecodeError:
        raise Refused(2, "invalid", "task must be UTF-8")
    if not text.strip() or len(task) > MAX_TASK or "\0" in text:
        raise Refused(2, "invalid", f"task must be nonblank, contain no NUL and be at most {MAX_TASK} bytes")
    flow = config["workflows"][key]
    request = {"schema": 1, "id": idem, "workflow": key, "chat": config["chat"], **flow,
               "task_sha256": hashlib.sha256(task).hexdigest(), "task_bytes": len(task)}
    config["storage"].parent.mkdir(parents=True, exist_ok=True)
    storage = private_dir(config["storage"])
    entry = private_dir(private_dir(storage / "launches") / launch_id(idem))
    with open(entry / "lock", "a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)  # serializes racing callers and restarts
        recorded = read_json(entry / "request.json")
        if recorded is not None:
            if recorded != request:
                raise Refused(3, "conflict", "this ID was already used with a different task, workflow or configuration",
                              "Use a new ID for new input, or restore the original input to replay.")
            return resume_launch(entry, recorded, wait)
        if any((entry / name).exists() for name in ("request.json", "task.txt", "launch.json", "launch.log", "run")):
            raise Refused(4, "uncertain", "launch directory has leftovers but no request record",
                          f"Inspect {entry} but do not delete it. Once you have confirmed no simon-says process uses it, retry with a NEW ID.")
        fd = os.open(entry / "task.txt", os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        with os.fdopen(fd, "wb") as file:
            file.write(task)
            file.flush()
            os.fsync(file.fileno())
        write_json(entry / "request.json", request)
        return launch(config, entry, request, wait)


def resume_launch(entry, request, wait):
    state = read_json(entry / "launch.json")
    keep = f"Inspect {entry} but do not delete it. Once you have confirmed no simon-says process uses it, retry with a NEW ID."
    # Once a request exists, a missing intent could also mean lost evidence.
    # Only the first caller may spawn. A replay must never guess.
    if not isinstance(state, dict) or state.get("state") not in ("launching", "started", "failed"):
        raise Refused(4, "uncertain", "launch record is missing or invalid", keep)
    pid = state.get("pid")
    if pid is not None and (type(pid) is not int or not 0 < pid < 2**31):
        raise Refused(4, "uncertain", "invalid launch process id", keep)
    if state["state"] == "failed":
        raise Refused(4, "failed", state.get("error", "launch failed"), "Fix the cause, then retry with a NEW ID. Evidence: " + str(entry))
    if state["state"] == "started" and not initialized(entry):
        raise Refused(4, "uncertain", "launch was recorded as started but its run state is missing or unreadable", keep)
    if state["state"] == "started" or initialized(entry):
        if state["state"] != "started":
            write_json(entry / "launch.json", {**state, "state": "started"})
        return result(entry, request, True)
    return pending(entry, request, state, wait)


def alive(pid):
    try:
        os.kill(pid, 0)
        return True
    except ProcessLookupError:
        return False
    except PermissionError:
        return True


def pending(entry, request, state, wait, replayed=True, proc=None):
    """A launch was spawned but Simon has not produced a run state yet."""
    pid = state.get("pid")
    deadline = time.monotonic() + wait
    while time.monotonic() < deadline:
        if initialized(entry):
            write_json(entry / "launch.json", {**state, "state": "started"})
            return result(entry, request, replayed)
        # A child we just spawned stays a zombie until polled, which kill(0) cannot see.
        exited = proc.poll() is not None if proc else pid and not alive(pid)
        if exited:
            break
        time.sleep(0.2)
    else:
        raise Refused(4, "uncertain", "Simon was started but has not initialized the run yet",
                      "Retry the same command later; it will confirm from the run's own state.")
    if initialized(entry):
        write_json(entry / "launch.json", {**state, "state": "started"})
        return result(entry, request, replayed)
    error = "Simon exited before initializing the run; see " + str(entry / "launch.log")
    write_json(entry / "launch.json", {**state, "state": "failed", "error": error})
    raise Refused(4, "failed", error, "Fix the cause, then retry with a NEW ID. Evidence: " + str(entry))


def launch(config, entry, request, wait):
    state = {"state": "launching", "at": time.time()}
    write_json(entry / "launch.json", state)  # intent first: a crash after this is "uncertain"
    log = os.open(entry / "launch.log", os.O_WRONLY | os.O_CREAT | os.O_APPEND, 0o600)
    try:
        proc = subprocess.Popen(
            [config["simon"], "run", request["template"], "--project", request["project"],
             "--run-dir", entry / "run", "--context", entry / "task.txt"],
            stdin=subprocess.DEVNULL, stdout=log, stderr=log, cwd=entry,
            close_fds=True, start_new_session=True)
    except OSError as error:
        message = f"could not execute simon-says: {error}"
        write_json(entry / "launch.json", {**state, "state": "failed", "error": message})
        raise Refused(4, "failed", message, "Fix the cause, then retry with a NEW ID.")
    finally:
        os.close(log)
    state["pid"] = proc.pid
    write_json(entry / "launch.json", state)
    return pending(entry, request, state, wait, False, proc)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)
    one = sub.add_parser("start", help="start a configured workflow with the task read from stdin")
    one.add_argument("--config", required=True)
    one.add_argument("--id", required=True, help="caller-supplied idempotency ID")
    one.add_argument("--workflow", required=True)
    one.add_argument("--wait", type=float, default=30.0, help="seconds to wait for Simon to initialize")
    args = parser.parse_args(argv)
    try:
        config = load_config(args.config)
        task = sys.stdin.buffer.read(MAX_TASK + 1)
        out = start(config, args.id, args.workflow, task, args.wait)
        code = 0
    except OSError as error:
        out = {"schema": 1, "result": "uncertain", "error": str(error),
               "recovery": "Check storage and inspect the existing run before retrying this ID."}
        code = 4
    except Refused as refusal:
        out = {"schema": 1, "result": refusal.result, "error": str(refusal)}
        if refusal.recovery:
            out["recovery"] = refusal.recovery
        code = refusal.code
    print(json.dumps(out, ensure_ascii=False))
    return code


if __name__ == "__main__":
    sys.exit(main())
