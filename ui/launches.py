"""Local workspace inventory and durable, idempotent launches."""
import fcntl
import hashlib
import json
import math
import os
import pwd
from pathlib import Path
import re
import subprocess
import sys
import time
import tomllib

from records import read_text, read_json

FANOUT_ARGV = ["simon-says", "fanout", "run", "--config"]
FANOUT_CONFIG = re.compile(r"[A-Za-z0-9._-][A-Za-z0-9._/-]{0,199}")
MAX_FANOUT_WORKERS = 64
ID = re.compile(r"[A-Za-z0-9._:-]{1,128}")
MAX_TASK = 32 * 1024  # Simon's own --context limit


class Refused(Exception):
    def __init__(self, code, result, error, recovery=None):
        super().__init__(error)
        self.code, self.result, self.recovery = code, result, recovery


def _inside(a, b):
    return a == b or b in a.parents


def fanout_config_name(text):
    """Find the exact fan-out command in a stage worker."""
    def good(name):
        parts = name.split("/") if isinstance(name, str) else []
        return (isinstance(name, str) and FANOUT_CONFIG.fullmatch(name) and not name.startswith("/")
                and all(part not in ("", ".", "..") for part in parts))
    try:
        data = tomllib.loads(text)
    except ValueError:
        return None
    roles, stages = data.get("roles"), data.get("stages")
    if not isinstance(roles, dict) or not isinstance(stages, dict):
        return None
    used = {s.get("worker") for s in stages.values() if isinstance(s, dict) and isinstance(s.get("worker"), str)}
    for name, role in roles.items():
        argv = role.get("argv") if isinstance(role, dict) else None
        if (name in used and role.get("kind") == "command" and isinstance(argv, list) and len(argv) == 5
                and argv[:4] == FANOUT_ARGV and good(argv[4])):
            return argv[4]
    return None


def fanout_info(template, project):
    """Fan-out launch limits from the trusted template and the project's own config.
    None: not a fan-out workflow. {"error": ...}: it is, but its settings cannot be read."""
    text = read_text(Path(template), 1 << 20)
    name = fanout_config_name(text) if text else None
    if not name:
        return None
    info = {"config": name}
    try:
        project = Path(project)
        path = (project / name)
        if not _inside(Path(os.path.realpath(path)), project):
            raise ValueError("config path leaves the project")
        cfg_text = read_text(path, 64 * 1024)
        if cfg_text is None:
            raise ValueError("config is missing, not a regular file or too large")
        cfg = tomllib.loads(cfg_text)
        top = cfg.get("max_workers", 8)
        if type(top) is not int or not 1 <= top <= MAX_FANOUT_WORKERS:
            raise ValueError(f"max_workers must be 1 to {MAX_FANOUT_WORKERS}")
        info["max_workers"] = top
        defaults = {"workers": min(2, top), "peers": True}
        source = cfg.get("input", "fanout-input.json")
        saved = None
        if isinstance(source, str) and FANOUT_CONFIG.fullmatch(source) and ".." not in source.split("/"):
            body = read_text(project / source, 4096)
            try:
                saved = json.loads(body) if body else None
            except ValueError:
                saved = None
        if isinstance(saved, dict) and type(saved.get("workers")) is int and 1 <= saved["workers"] <= top:
            defaults["workers"] = saved["workers"]
            if isinstance(saved.get("peers"), bool):
                defaults["peers"] = saved["peers"]
        info.update(defaults=defaults)
    except (OSError, ValueError) as error:
        info["error"] = f"Fan-out settings unavailable: {error}"
    return info


def check_fanout(choice, info):
    """The user's frozen worker count and peer switch, validated against the project's limit."""
    if not info or info.get("error") or "max_workers" not in info:
        raise Refused(2, "invalid", (info or {}).get("error") or "This workflow does not offer fan-out settings.")
    if not isinstance(choice, dict) or set(choice) != {"workers", "peers"}:
        raise Refused(2, "invalid", "Fan-out settings are workers and peers.")
    workers, peers = choice["workers"], choice["peers"]
    if type(workers) is not int or not 1 <= workers <= info["max_workers"]:
        raise Refused(2, "invalid", f"Choose 1 to {info['max_workers']} workers.")
    if type(peers) is not bool:
        raise Refused(2, "invalid", "Peers must be on or off.")
    return {"workers": workers, "peers": peers}


def simon_shim(config):
    """Private directory whose only entry is simon-says -> the configured binary.
    Role argv uses the bare name, so fan-out must resolve exactly this build."""
    try:
        config["storage"].parent.mkdir(parents=True, exist_ok=True)
        folder = private_dir(private_dir(config["storage"]) / "bin")
        link, target = folder / "simon-says", str(config["simon"])
        if not (link.is_symlink() and os.readlink(link) == target):
            temp = folder / f".simon-says.{os.getpid()}"
            temp.unlink(missing_ok=True)
            temp.symlink_to(target)
            os.replace(temp, link)
        return str(folder)
    except (OSError, Refused):
        return str(config["simon"].parent)


def child_env(config, template=None):
    """Environment for Simon children: unchanged unless the config names trusted tool directories
    or the workflow runs fan-out (then the configured simon-says leads PATH)."""
    first = []
    if template is not None:
        text = read_text(Path(template), 1 << 20)
        if text and fanout_config_name(text):
            first = [simon_shim(config)]
    path = first + list(config.get("path", []))
    if not path:
        return None
    env = dict(os.environ)
    # Hosts can clear USER. Claude uses it to find the macOS Keychain login.
    if sys.platform == "darwin" and not env.get("USER"):
        env["USER"] = pwd.getpwuid(os.getuid()).pw_name
    env["PATH"] = ":".join(path + [env.get("PATH") or "/usr/bin:/bin"])
    return env


def private_dir(path):
    if path.is_symlink():
        raise Refused(2, "invalid", f"Refusing linked storage: {path}")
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


def verified_task(entry, request):
    """Return the original bounded task only if it still matches the launch receipt."""
    path = entry / "task.txt"
    try:
        if path.is_symlink() or not path.is_file():
            return None
        with path.open("rb") as stream:
            raw = stream.read(MAX_TASK + 1)
        if len(raw) <= MAX_TASK and hashlib.sha256(raw).hexdigest() == request.get("task_sha256"):
            return raw.decode("utf-8")
    except (OSError, UnicodeError):
        pass
    return None


def initialized(entry):
    state = read_json(entry / "run" / "state.json")
    return isinstance(state, dict) and "state" in state


def result(entry, request, replayed):
    out = {"schema": 1, "result": "started", "replayed": replayed, "id": request["id"],
           "workflow": request["workflow"], "launch": entry.name, "run_dir": str(entry / "run")}
    if "fanout" in request:
        out["fanout"] = request["fanout"]
    return out


def start(config, idem, key, task, wait=30.0, *, binding=None, fanout=None):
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
    if "inventory" in config and inventory(config["inventory"]).get(key) != flow:
        raise Refused(2, "invalid", "The workflow moved. Reopen the workspace.")
    request = {"schema": 1, "id": idem, "workflow": key, **(binding or {}), **flow,
               "task_sha256": hashlib.sha256(task).hexdigest(), "task_bytes": len(task)}
    context = None
    if fanout is not None:
        # The plain task stays the user-visible record. Frozen choices travel in a separate
        # context file and in the request, so replay, retry and reconnect see the same launch.
        request["fanout"] = check_fanout(fanout, fanout_info(flow["template"], flow["project"]))
        context = json.dumps({"simon_fanout": request["fanout"], "task": text}, ensure_ascii=False).encode("utf-8")
        if len(context) > MAX_TASK:
            raise Refused(2, "invalid", f"task is too long once fan-out settings are added (limit {MAX_TASK} bytes)")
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
        if any((entry / name).exists() for name in ("request.json", "task.txt", "context.json", "launch.json", "launch.log", "run")):
            raise Refused(4, "uncertain", "launch directory has leftovers but no request record",
                          f"Inspect {entry} but do not delete it. Once you have confirmed no simon-says process uses it, retry with a NEW ID.")
        fd = os.open(entry / "task.txt", os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        with os.fdopen(fd, "wb") as file:
            file.write(task)
            file.flush()
            os.fsync(file.fileno())
        if context is not None:
            fd = os.open(entry / "context.json", os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
            with os.fdopen(fd, "wb") as file:
                file.write(context)
                file.flush()
                os.fsync(file.fileno())
        write_json(entry / "request.json", request)
        return launch(config, entry, request, wait)


def recheck(entry, request, wait):
    with (entry / "lock").open("r") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        if read_json(entry / "request.json") != request:
            raise Refused(4, "uncertain", "Launch record changed. Refresh the run.")
        return resume_launch(entry, request, wait)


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
             "--run-dir", entry / "run", "--context",
             entry / ("context.json" if "fanout" in request else "task.txt")],
            stdin=subprocess.DEVNULL, stdout=log, stderr=log, cwd=entry, env=child_env(config, request["template"]),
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



def inventory(folder):
    if folder.is_symlink() or not folder.is_dir():
        raise Refused(2, "invalid", f"Expected a workflows directory at {folder}.")
    flows = {}
    for project in sorted(folder.iterdir()):
        template = project / "workflow.toml"
        if (project.name.startswith(".") or project.is_symlink() or not project.is_dir()
                or template.is_symlink() or not template.is_file()):
            continue
        key = project.name if re.fullmatch(r"[A-Za-z0-9._-]{1,64}", project.name) else launch_id(project.name)
        if key in flows:
            raise Refused(2, "invalid", f"Duplicate workflow key: {key}")
        flows[key] = {"project": str(project), "template": str(template)}
    return flows


def discover(root, simon):
    root = Path(root).resolve()
    marker = root / "simon.toml"
    try:
        data = tomllib.loads(read_text(marker, 65536) or "")["workspace"]
        label = data["label"]
        folder = data.get("workflows", "workflows")
        if not isinstance(label, str) or not label.strip() or folder not in (".", "workflows"):
            raise ValueError
    except (KeyError, TypeError, ValueError):
        raise Refused(2, "invalid", f'Expected {marker} with [workspace] and label = "My project".')
    base = Path.home() / ("Library/Application Support/Simon" if sys.platform == "darwin" else ".local/share/simon")
    storage = base / "workspaces" / launch_id(str(root)) / "runs"
    folder = root / folder
    flows = inventory(folder)
    for flow in flows.values():
        if _inside(storage.resolve(), Path(flow["project"])):
            raise Refused(2, "invalid", "Workspace storage must be outside the workflow project.")
    return dict(simon=Path(simon), label=label.strip(), inventory=folder, storage=storage, workflows=flows,
                previous=base / "runs" / "launches")
