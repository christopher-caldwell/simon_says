"""Project a saved Simon run for the browser or an embedded host."""
import hashlib
import json
import os
from pathlib import Path
import re
import signal
import stat
import subprocess
import tempfile
import threading

import fanout_view
from records import clean, read_json
from progress import frozen_template, run_steps, topology

CLI_TIMEOUT = 15
CLI_MAX_OUTPUT = 8 * 1024 * 1024
LIST_LIMIT = 60
ENV = {"PATH": "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin", "LANG": "en_US.UTF-8"}
ACTION = re.compile(r"action-[0-9]{1,9}")


class Gone(Exception):
    """A requested launch is not a valid, matching record."""


class Failed(Exception):
    pass


class Changed(Failed):
    """The selection no longer matches the recorded run."""


class Viewer:
    def __init__(self, simon, path=()):
        self.simon = simon
        self.env = {**ENV, "PATH": ":".join([*path, ENV["PATH"]])}
        self.observed = {}
        self.lock = threading.Lock()
        self.slots = threading.BoundedSemaphore(4)
        self.procs, self.closing = set(), False
        self.cache = {}

    def info(self):
        single = next(iter(self.observed)) if len(self.observed) == 1 else None
        return {"standalone": True, "single": single}

    def runs(self):
        rows = [self.observed_summary(key) for key in self.observed]
        return {"runs": rows, "skipped": 0, "limit": LIST_LIMIT}

    def detail(self, name):
        if name not in self.observed:
            raise Gone()
        directory = self.observed[name][1]
        return self.read_trace(name, directory, {"launch": self.observed_summary(name),
                                                "run_dir": str(directory), "readonly": True})

    # ---- Simon CLI (read-only calls only) ----
    def cli(self, *args):
        if self.closing:
            raise Failed("Panel is closing.")
        with self.slots:
            try:
                proc = subprocess.Popen([str(self.simon), *args], stdin=subprocess.DEVNULL,
                                        stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, env=self.env,
                                        cwd="/", start_new_session=True)
            except OSError:
                raise Failed("Could not execute simon-says.")
            with self.lock:
                self.procs.add(proc)
            try:
                out, _ = proc.communicate(timeout=CLI_TIMEOUT)
            except subprocess.TimeoutExpired:
                self._kill(proc)
                raise Failed("simon-says did not answer in time.")
            finally:
                with self.lock:
                    self.procs.discard(proc)
        if proc.returncode != 0 or len(out) > CLI_MAX_OUTPUT:
            raise Failed("simon-says could not read this run.")
        try:
            data = json.loads(out)
        except ValueError:
            raise Failed("simon-says returned output this panel cannot read.")
        if not isinstance(data, dict) or not isinstance(data.get("state"), dict):
            raise Failed("simon-says returned an unexpected shape.")
        return data

    @staticmethod
    def _kill(proc):
        try:
            os.killpg(proc.pid, signal.SIGKILL)
        except OSError:
            pass
        try:
            proc.communicate(timeout=2)
        except Exception:
            pass

    def shutdown(self):
        """Stop only our own read-only CLI children. Detached controllers are never touched."""
        self.closing = True
        with self.lock:
            procs = list(self.procs)
        for proc in procs:
            self._kill(proc)

    def run_status(self, directory):
        path = directory / "state.json"
        try:
            info = path.stat()
        except OSError:
            raise Failed("run state missing")
        key = (str(path), info.st_mtime_ns, info.st_size)
        with self.lock:
            hit = self.cache.get(key)
        if hit:
            return hit
        data = self.cli("status", str(directory))
        state = data["state"]
        view = {"run_id": clean(data.get("run_id"), 64), "status": clean(state.get("status"), 40), "stage": clean(state.get("stage"), 80),
                "gate": clean(state.get("gate"), 40), "digest": clean(data.get("snapshot_digest"), 64),
                "baseline": clean((data.get("worktree") or {}).get("baseline"), 64),
                "pending": "clarification" if isinstance(state.get("pending_clarification"), dict)
                else "approval" if isinstance(state.get("pending_approval"), dict) else None}
        with self.lock:
            self.cache = {k: v for k, v in self.cache.items() if k[0] != key[0]}
            self.cache[key] = view
        return view

    def observe(self, label, directory):
        # Only the launcher or host can supply a path. Browser requests use opaque IDs.
        name = "view-" + hashlib.sha256(str(directory).encode()).hexdigest()[:24]
        self.observed[name] = (clean(label, 100), directory)

    def observed_summary(self, name):
        label, directory = self.observed[name]
        row = dict(launch=name, workflow="Read only", title=label, phase="unreadable", created=0, readonly=True)
        try:
            state = self.run_status(directory)
            row.update(phase="run", status=state["status"], stage=state["stage"], gate=state["gate"], pending=state["pending"],
                       created=(directory / "state.json").stat().st_mtime)
        except (Failed, OSError):
            pass
        return row

    def read_trace(self, name, directory, out):
        status = self.run_status(directory)
        trace = self.cli("trace", str(directory), "--json")
        try:
            if Path(trace.get("run_dir", "")).resolve() != directory.resolve():
                raise Failed("Trace belongs to a different run.")
        except (OSError, RuntimeError):
            raise Failed("Trace belongs to a different run.")
        state = trace["state"]
        out["run"] = {
            "status": clean(state.get("status"), 40), "stage": clean(state.get("stage"), 80),
            "gate": clean(state.get("gate"), 40), "stop_reason": clean(state.get("stop_reason"), 300),
            "digest": status["digest"], "liveness": "recorded state only; no process is probed"}
        out["decision"] = self.decision_for(name, state, trace, out.get("readonly", False))
        raw = trace.get("actions") if isinstance(trace.get("actions"), list) else []
        out["actions"] = [self.action(a, name) for a in raw
                          if isinstance(a, dict) and ACTION.fullmatch(str(a.get("action_id")))]
        self.subtitles(directory, out["actions"])
        out["steps"] = run_steps(directory, trace, out["actions"], status["digest"])
        out["graph"] = topology(frozen_template(directory, status["digest"]), out["steps"])
        fan = fanout_view.groups_view(self, directory, raw, status.get("run_id", ""))
        if out["graph"]:
            out["children"] = self.children(directory, raw) + (fan["children"] if fan else [])
        if fan:
            groups = fan["groups"]
            blocked = next((a for a in reversed(out["actions"]) if a["outcome"] == "blocked" and a["report"]), None)
            out["fanout"] = {"groups": groups, "attention": fanout_view.attention(groups),
                             "recovery": fanout_view.recovery(directory, groups, out["run"]["status"]),
                             "failure": blocked and {"action": blocked["id"], "text": blocked["report"]}}
        out["report"] = self.report(directory, state, out.get("children", []), out["run"]["status"], status.get("baseline", ""))
        out["path_rev"] = hashlib.sha256(json.dumps(
            [name, out["run"], out["steps"]], sort_keys=True).encode()).hexdigest()[:16]
        out["launch"]["status"] = out["run"]["status"]
        out["actions_total"] = trace.get("actions_total") if isinstance(trace.get("actions_total"), int) else len(out["actions"])
        out["truncated"] = len(out["actions"]) < out["actions_total"]
        return out

    @staticmethod
    def subtitles(directory, actions):
        # Advisory text only. Keep it out of decision and evidence revisions.
        for row in actions:
            if not row["current"] or row["outcome"] or row["failed"]:
                continue
            folder = directory / "actions" / row["id"]
            path = folder / "subtitle.txt"
            try:
                if folder.parent.is_symlink() or folder.is_symlink() or path.is_symlink() or not path.is_file():
                    continue
                with path.open("rb") as stream:
                    row["progress"] = clean(stream.read(1024).decode("utf8", "replace"), 240)
            except OSError:
                pass  # Optional while an adapter starts or exits.

    def children(self, directory, actions):
        """Correlate local child runs with their parent action by source and baseline."""
        root = directory / "branches"
        if root.is_symlink() or not root.is_dir():
            return []
        parent = {a["baseline_commit"]: a["action_id"] for a in actions
                  if isinstance(a, dict) and isinstance(a.get("baseline_commit"), str)
                  and ACTION.fullmatch(str(a.get("action_id")))}
        result = []
        try:
            with os.scandir(root) as entries:
                paths = []
                for entry in entries:
                    if entry.is_dir(follow_symlinks=False) and re.fullmatch(r"[a-zA-Z0-9_-]{1,80}", entry.name):
                        paths.append(Path(entry.path))
                        if len(paths) == 8:
                            break
        except OSError:
            return []
        for path in sorted(paths):
            try:
                state = path / "state.json"
                if state.is_symlink() or not state.is_file() or state.stat().st_size > 8 << 20:
                    continue
                record = read_json(state)
                tree = record["worktree"]
                owner = parent.get(tree["baseline"])
                if not owner or tree["source"] != str(directory / "worktree") or tree["run_dir"] != str(path):
                    continue
                trace = self.cli("trace", str(path), "--json")
                if trace.get("run_dir") != str(path):
                    continue
                rows = [self.action(a, str(path)) for a in trace.get("actions", [])
                        if isinstance(a, dict) and ACTION.fullmatch(str(a.get("action_id")))]
                self.subtitles(path, rows)
                steps = run_steps(path, trace, rows, record["snapshot_digest"])
                for row in rows:
                    row["ref"] = f"branches/{path.name}/{row['id']}"  # action IDs repeat in every run
                result.append(dict(name=path.name, owner=owner, steps=steps, actions=rows,
                                   baseline=tree["baseline"], accepted=clean(trace["state"].get("accepted_commit"), 64),
                                   stop_reason=clean(trace["state"].get("stop_reason"), 300),
                                   status=clean(trace["state"].get("status"), 40)))
            except (OSError, Failed, KeyError, ValueError, TypeError, RecursionError):
                continue  # Child state may still be initializing.
        return result

    def git(self, worktree, *args, limit=1 << 16):
        """Read-only Git query on immutable objects; no config-driven diff or replace refs."""
        with tempfile.TemporaryFile() as out:
            subprocess.run(["/usr/bin/git", "--no-replace-objects", "-C", worktree, *args], env=self.env,
                           stdout=out, stderr=subprocess.DEVNULL, stdin=subprocess.DEVNULL, timeout=10, check=True)
            out.seek(0)
            return out.read(limit + 1)

    @staticmethod
    def read_regular(path, limit=1 << 16):
        """Bounded read of a regular file. Symlinks, FIFOs and devices are refused, never opened blocking."""
        fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK | os.O_CLOEXEC)
        try:
            if not stat.S_ISREG(os.fstat(fd).st_mode):
                raise OSError("not a regular file")
            with os.fdopen(fd, "rb", closefd=False) as stream:
                return stream.read(limit + 1)
        finally:
            os.close(fd)

    def blob_id(self, worktree, rev):
        try:
            return self.git(worktree, "rev-parse", "--verify", rev, limit=128).decode().strip()
        except (OSError, subprocess.SubprocessError):
            return None

    def maintenance_note(self, worktree, child):
        """Outcome of a finished branch as its own accepted checkpoint records it (repair.json), if any."""
        if child["status"] != "complete":
            return child["stop_reason"]
        try:
            record = json.loads(self.git(worktree, "cat-file", "blob", child["accepted"] + ":repair.json"))
            if record.get("repaired", record.get("installed")) is False:
                return "failed: " + clean(record.get("error"), 160)
        except (OSError, ValueError, AttributeError, subprocess.SubprocessError):
            pass
        return ""

    def report(self, directory, state, children, status, baseline=""):
        """The Markdown report, read only from an accepted Git checkpoint, never from a mutable file.

        It must be produced by this run: the blob must differ from the run's initial checkpoint, so a
        research.md already in the project cannot appear as a result. A completed branch whose baseline is
        this run's accepted checkpoint publishes independently of its siblings. Its publication copy is the one
        that branch wrote; a sibling's file never vouches for it."""
        worktree = directory / "worktree"
        commit = state.get("accepted_commit")
        sources = [("run", commit, None)] if status == "complete" else []
        sources = [(f"branches/{c['name']}", c["accepted"], c) for c in children
                   if c["status"] == "complete" and c["baseline"] == commit] + sources
        initial = self.blob_id(worktree, baseline + ":research.md") if baseline else None
        for source, sha, child in sources:
            if not re.fullmatch("[0-9a-f]{40,64}", sha or ""):
                continue
            try:
                if child:
                    self.git(worktree, "merge-base", "--is-ancestor", commit, sha)
                blob = self.git(worktree, "cat-file", "blob", sha + ":research.md")
                text = blob[:1 << 16].decode("utf-8")
                if initial and self.blob_id(worktree, sha + ":research.md") == initial:
                    continue
            except (OSError, UnicodeError, subprocess.SubprocessError):
                continue
            if "\0" in text:
                continue
            # The publisher: this branch, or for the joined parent the branch whose checkpoint holds the same bytes.
            owner = child
            if owner is None:
                owner = next((c for c in children if c["status"] == "complete" and c["accepted"] and
                              self.blob_id(worktree, c["accepted"] + ":research.md") == self.blob_id(worktree, sha + ":research.md")), None)
            path = (directory / "branches" / owner["name"] if owner else directory) / "publication/research.md"
            match = "none"
            try:
                match = "matches" if self.read_regular(path) == blob else "differs"
            except FileNotFoundError:
                pass
            except OSError:
                match = "unreadable"
            others = [{"name": c["name"], "status": c["status"], "reason": self.maintenance_note(worktree, c)}
                      for c in children if child is None or c["name"] != child["name"]]
            return {"source": source, "commit": sha, "text": clean(text, 1 << 16, multiline=True),
                    "truncated": len(blob) > 1 << 16, "publication": match, "others": others}
        return None

    def decision_for(self, name, state, trace, readonly):
        return self.decision(state, trace)

    @staticmethod
    def decision(state, trace):
        status = state.get("status")
        ask = state.get("pending_clarification")
        if status == "awaiting_clarification" and isinstance(ask, dict):
            return {"kind": "clarification", "request": ask["request_id"], "role": clean(ask.get("role"), 80),
                    "text": clean(ask.get("question"), 1000, multiline=True),
                    "hint": "Reply in the configured chat or answer with the Simon CLI."}
        if status == "awaiting_approval":
            steps = trace.get("next_steps") if isinstance(trace.get("next_steps"), list) else []
            return {"kind": "approval", "text": "Checkpoint needs approval.",
                    "hint": "Approve only in Simon. " + clean(steps[0] if steps else "", 400)}
        steps = trace.get("next_steps") if isinstance(trace.get("next_steps"), list) else []
        feedback = trace.get("feedback") if isinstance(trace.get("feedback"), list) else []
        if status == "stopped":
            reason = clean(state.get("stop_reason"), 300) or "Run stopped."
            if feedback:
                reason += "\nLast feedback: " + clean(feedback[-1], 200)
            return {"kind": "stopped", "text": reason,
                    "hint": "Simon: " + (clean(steps[-1], 300) if steps else "Inspect the run and follow its recovery guide.")}
        if status == "ready":
            failed = next((a for a in reversed(trace.get("actions") or []) if isinstance(a, dict) and a.get("failed")), None)
            reason = "Ready to resume. No controller is recorded as running."
            if failed:
                reason += " Last failure: " + clean(failed.get("failure"), 200)
            return {"kind": "ready", "text": reason,
                    "hint": "Resume with the Simon CLI."}
        return None

    @staticmethod
    def action(a, name):
        ro = a.get("recorded_outcome") if isinstance(a.get("recorded_outcome"), dict) else {}
        ap = a.get("applied") if isinstance(a.get("applied"), dict) else None
        tr = ap.get("transition") if ap and isinstance(ap.get("transition"), dict) else None
        item = {
            "id": a["action_id"], "stage": clean(a.get("stage"), 80), "gate": clean(a.get("gate"), 40),
            "role": clean(a.get("role"), 80), "attempt": a.get("attempt") if isinstance(a.get("attempt"), int) else None,
            "current": a.get("current") is True, "disposition": clean(a.get("disposition"), 60),
            "outcome": clean(ro.get("response_outcome"), 40), "route": clean(ro.get("route"), 80),
            "exit_code": ro.get("exit_code") if isinstance(ro.get("exit_code"), int) else None,
            "candidate": clean(ro.get("candidate_commit"), 40), "inspected": clean(ro.get("inspected_commit"), 40),
            "report": clean(ro.get("report_excerpt"), 500, multiline=True),
            "failed": a.get("failed") is True, "failure": clean(a.get("failure"), 300),
            "applied": ap and {"via": clean(ap.get("via"), 40), "status": clean(ap.get("status_after"), 40),
                               "stage": clean(ap.get("stage_after"), 80), "gate": clean(ap.get("gate_after"), 40),
                               "transition": tr and {"from": clean(tr.get("from"), 80), "to": clean(tr.get("to"), 80),
                                                     "route": clean(tr.get("route"), 80)}},
        }
        item["rev"] = hashlib.sha256(json.dumps([name, item], sort_keys=True).encode()).hexdigest()[:16]
        return item
