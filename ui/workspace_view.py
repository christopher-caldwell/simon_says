"""Workspace operations for the local run viewer. No HTTP or desktop lifecycle code."""
import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import subprocess
import tempfile
import threading
import tomllib

import fanout_view
import launches
from progress import approval_effect, preview_steps
from records import _BAD
from viewer import Changed, Failed, Gone, LIST_LIMIT, Viewer, clean

LAUNCH = re.compile(r"[0-9a-f]{32}")


class WorkspacePanel(Viewer):
    def __init__(self, config, root, config_path):
        super().__init__(config["simon"], config.get("path", []))
        self.config, self.root, self.config_path = config, root, config_path
        self.launches = config["storage"] / "launches"
        self.flows = config["workflows"]
        self.allow_review = True
        self.issued = {}  # attempt IDs this session issued; insertion-ordered, bounded
        self.approving = {}
        self.reviewed = {}
        if "previous" in config:
            self.observe_previous(config["previous"])

    def observe_previous(self, parent):
        """Older local launches stay read-only. Match both project and template."""
        if not parent.is_dir() or parent.is_symlink():
            return
        for entry in sorted(parent.iterdir()):
            if len(self.observed) >= LIST_LIMIT:
                break
            if not LAUNCH.fullmatch(entry.name) or entry.is_symlink() or (entry / "run").is_symlink():
                continue
            receipt = launches.read_json(entry / "request.json")
            if not isinstance(receipt, dict) or not (entry / "run/state.json").is_file():
                continue
            if any(all(receipt.get(k) == v for k, v in f.items()) for f in self.flows.values()):
                self.observe(launches.verified_task(entry, receipt) or entry.name, entry / "run")

    def info(self):
        return {"workspace": self.config["label"], "root": str(self.root), "automatic": True,
                "workflows": self.workflows(), "max_task": launches.MAX_TASK, "local": True}

    def workflows(self):
        flows = []
        for key, flow in sorted(self.flows.items()):
            head = {}
            name = purpose = ""
            digest = ""
            try:
                text = launches.read_text(Path(flow["template"]), 1 << 20)
                if text is not None:
                    digest = hashlib.sha256(text.encode()).hexdigest()[:12]
                    head = tomllib.loads(text)
                name, purpose = clean(head.get("name"), 80), clean(head.get("purpose"), 200)
            except (OSError, ValueError, UnicodeError):
                pass
            rel = os.path.relpath(flow["project"], self.root)
            fan = launches.fanout_info(flow["template"], flow["project"])
            label = Path(flow["project"]).name if "inventory" in self.config else key
            issue = ""
            if "inventory" in self.config:
                try:
                    validation = subprocess.run([self.simon, "validate", flow["template"]],
                                                stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                                                stderr=subprocess.PIPE, timeout=10, env=self.env)
                    if validation.returncode:
                        issue = clean(validation.stderr.decode("utf-8", "replace"), 400) or "Validation failed."
                except (OSError, subprocess.TimeoutExpired):
                    issue = "Could not validate the workflow. Check simon-says validate."
            flows.append({"key": key, "issue": issue, "label": label, "steps": preview_steps(head), "name": name, "purpose": purpose, "template": flow["template"],
                          "project": flow["project"], "project_rel": "." if rel == "." else rel, "sha": digest,
                          "fanout": fan and {k: fan[k] for k in ("max_workers", "defaults", "error") if k in fan}})
        return flows

    def direct_answer(self, request):
        return True

    def accepts(self, request):
        return True

    # ---- launch records ----
    def record(self, name):
        """The validated request for one launch directory, or None. Never trusts a path from the page."""
        if not LAUNCH.fullmatch(name or ""):
            return None
        entry = self.launches / name
        try:
            if entry.is_symlink() or not entry.is_dir() or (entry / "run").is_symlink():
                return None
            request = launches.read_json(entry / "request.json")
            if not (isinstance(request, dict) and all(isinstance(request.get(k), str) for k in
                    ("id", "workflow", "template", "project", "task_sha256"))):
                return None
            flow = self.flows.get(request["workflow"])
            if not (launches.ID.fullmatch(request["id"]) and launches.launch_id(request["id"]) == name
                    and flow and self.accepts(request)
                    and ("fanout" not in request or self.frozen_fanout(request["fanout"]))
                    and request["template"] == flow["template"] and request["project"] == flow["project"]):
                return None
            return entry, request, (entry / "request.json").stat().st_mtime
        except (OSError, ValueError):
            return None

    @staticmethod
    def frozen_fanout(value):
        return (isinstance(value, dict) and set(value) == {"workers", "peers"} and type(value["workers"]) is int
                and 1 <= value["workers"] <= launches.MAX_FANOUT_WORKERS and type(value["peers"]) is bool)

    def require_record(self, name):
        record = self.record(name)
        if not record:
            raise Gone()
        return record

    def names(self):
        try:
            with os.scandir(self.launches) as it:
                found = []
                for e in it:
                    if LAUNCH.fullmatch(e.name) and e.is_dir(follow_symlinks=False):
                        try:
                            found.append((e.stat().st_mtime, e.name))
                        except OSError:
                            pass
        except OSError:
            return []
        return [n for _, n in sorted(found, reverse=True)]

    def phase(self, entry):
        """(phase, error text, run view or None) from launch evidence and the CLI."""
        launch = launches.read_json(entry / "launch.json")
        state = launch.get("state") if isinstance(launch, dict) else None
        if launches.initialized(entry):
            try:
                return "run", None, self.status(entry)
            except Failed:
                return "unreadable", None, None
        if state == "failed":
            return "failed", clean(launch.get("error"), 300), None
        if state == "launching":
            return "starting", None, None
        return "uncertain", None, None

    def status(self, entry):
        return self.run_status(entry / "run")

    def summary(self, name, entry, request, created):
        phase, error, run = self.phase(entry)
        row = {"launch": name, "workflow": request["workflow"], "id": request["id"], "created": created,
               "phase": phase}
        if "inventory" in self.config:
            row["workflow"] = Path(request["project"]).name
        task = launches.verified_task(entry, request)
        if task:
            if row["workflow"] == "magic-lab" and "\n" in task:
                scenario, task = task.split("\n", 1)
                row["scenario"] = clean(scenario, 40)
            row["title"] = clean(task, 100)
        if "fanout" in request:
            row["fanout"] = request["fanout"]
        if error:
            row["error"] = error
        if run:
            row.update(status=run["status"], stage=run["stage"], gate=run["gate"], pending=run["pending"])
            if "fanout" in request and not run["pending"] and fanout_view.waiting_children(entry / "run"):
                row["pending"] = "worker"
        return row

    def runs(self):
        rows, skipped = [], 0
        for name in self.names():
            rec = self.record(name)
            if not rec:
                skipped += 1
                continue
            if len(rows) < LIST_LIMIT:
                rows.append(self.summary(name, *rec))
        rows.extend(self.observed_summary(name) for name in self.observed)
        return {"runs": rows, "skipped": skipped, "limit": LIST_LIMIT}

    # ---- run detail ----
    def detail(self, name):
        if name in self.observed:
            return super().detail(name)
        entry, request, created = self.require_record(name)
        out = {"launch": self.summary(name, entry, request, created), "run_dir": str(entry / "run")}
        out["direct_answer"] = self.direct_answer(request)
        if out["launch"]["phase"] != "run":
            if out["launch"]["phase"] == "failed":
                out["log_tail"] = self.log_tail(entry)
            return out
        return self.read_trace(name, entry / "run", out)

    def decision_for(self, name, state, trace, readonly):
        decision = self.decision(state, trace)
        if decision and decision["kind"] == "approval" and self.allow_review and not readonly:
            pending = state.get("pending_approval") or {}
            decision.update(review=pending.get("approval_id"),
                                   hint="Check the reviewed changes before continuing.")
            with self.lock:
                progress = self.approving.get((name, pending.get("approval_id")))
            if progress:
                decision.update(review=None if progress == "pending" else pending.get("approval_id"),
                                       hint="Submitting approval…" if progress == "pending" else
                                       "Approval failed. Inspect approval.log in the launch directory.")
        return decision

    @staticmethod
    def log_tail(entry):
        try:
            with open(entry / "launch.log", "rb") as log:
                log.seek(0, os.SEEK_END)
                log.seek(max(0, log.tell() - 1200))
                return clean(log.read(1200).decode("utf-8", "replace"), 700, multiline=True)
        except OSError:
            return ""

    # ---- optional checkpoint review ----
    def review(self, name, expected):
        if not self.allow_review:
            raise Gone()
        entry, _, _ = self.require_record(name)
        run = entry / "run"
        status = self.cli("status", run)
        state = status["state"]
        pending = state.get("pending_approval") or {}
        if not expected or state.get("status") != "awaiting_approval" or pending.get("approval_id") != expected:
            raise Changed("This checkpoint changed. Refresh the run.")
        trace = self.cli("trace", run, "--json")
        reviewer = next((a for a in trace["actions"] if a["action_id"] == pending["review_action"]), {})
        base, commit = reviewer.get("baseline_commit"), pending["commit"]
        if (not all(re.fullmatch("[0-9a-f]{40,64}", x or "") for x in (base, commit))
                or reviewer.get("candidate_commit_input") != commit or state["accepted_commit"] != commit):
            raise Failed("The reviewed range is unavailable. Review with the Simon CLI.")
        # Compare immutable objects only. Do not execute external diff drivers or text converters.
        try:
            with tempfile.TemporaryFile() as output:
                subprocess.run(["/usr/bin/git", "--no-replace-objects", "diff", "--no-ext-diff",
                                "--no-textconv", "--no-color", "--no-renames", "--ignore-submodules=none",
                                base, commit, "--"], cwd=run / "worktree", env=self.env,
                               stdout=output, stderr=subprocess.DEVNULL, stdin=subprocess.DEVNULL,
                               timeout=10, check=True)
                if output.tell() > 128 * 1024:
                    raise Failed("This change is too large for the panel. Use the Simon CLI.")
                output.seek(0)
                patch = output.read().decode()
        except (OSError, UnicodeError, subprocess.SubprocessError):
            raise Failed("Cannot display this checkpoint. Review it with the Simon CLI.")
        if "Binary files " in patch or _BAD.search(patch):
            raise Failed("This change needs external review. Use the Simon CLI.")
        identity = {"id": expected, "commit": commit, "base": base, "digest": status["snapshot_digest"]}
        with self.lock:
            self.reviewed[name] = identity
        report = self.action(reviewer, name)
        return {**identity, "effect": approval_effect(run, status["snapshot_digest"], state),
                "verification": f'{report["role"]} · {report["outcome"]} · {report["report"] or "No report excerpt"}',
                "route": pending.get("route"), "reviewer": pending["review_action"], "patch": patch,
                "patch_id": hashlib.sha256(patch.encode()).hexdigest()}

    def approve(self, name, data):
        if not self.allow_review:
            raise Gone()
        entry, request, _ = self.require_record(name)
        # Consume the identity we actually displayed. The CLI checks it under the run lock.
        # Re-running trace and git here would make closing the viewer interrupt submission.
        with self.lock:
            review = self.reviewed.get(name)
            if not review or any(data.get(k) != v for k, v in review.items()):
                raise Changed("This checkpoint changed. Review it again.")
            key = (name, review["id"])
            if self.approving.get(key) == "pending":
                raise Failed("Approval already submitted. Check the run.")
            with (entry / "approval.log").open("ab") as log:
                proc = subprocess.Popen([self.config["simon"], "approve", entry / "run",
                                         "--expected-approval", review["id"], "--expected-commit", review["commit"],
                                         "--expected-digest", review["digest"]], cwd=entry, stdin=subprocess.DEVNULL,
                                        env=launches.child_env(self.config, request["template"]),
                                        stdout=log, stderr=log, start_new_session=True)
            self.reviewed.pop(name)
            self.approving[key] = "pending"

        def finish():
            code = proc.wait()
            with self.lock:
                if code:
                    self.approving[key] = "failed"
                else:
                    self.approving.pop(key, None)

        threading.Thread(target=finish, daemon=True).start()
        return {"submitted": True}

    def attempt(self):
        with self.lock:
            key = "panel-" + secrets.token_hex(16)
            self.issued[key] = True
            while len(self.issued) > 64:
                del self.issued[next(iter(self.issued))]
        return key

    def start(self, attempt, key, task, choice=None, focus=None, fanout=None):
        if attempt not in self.issued:
            raise launches.Refused(2, "invalid", "Unknown start attempt. Reload the panel and try again.")
        if key not in self.flows:
            raise launches.Refused(2, "invalid", "That workflow is not configured for this folder.")
        binding = self.binding(choice, focus)
        return self.finish(attempt, key, task, 20.0, binding, fanout)

    def binding(self, choice, focus):
        if choice is not None or focus is not None:
            raise launches.Refused(2, "invalid", "This workspace has no chat connection.")
        return {}

    def check(self, name):
        entry, request, _ = self.require_record(name)
        task = launches.verified_task(entry, request)
        if task is None:
            raise launches.Refused(4, "uncertain", "Cannot verify the saved task against its launch receipt.")
        # Recheck the existing receipt under the launch lock. Never recreate a missing launch.
        try:
            got = launches.recheck(entry, request, 5.0)
            return {"result": "started", "replayed": True, "launch": got["launch"]}
        except launches.Refused as error:
            return {"result": error.result, "error": str(error), "recovery": error.recovery}

    def finish(self, idem, key, task, wait, binding, fanout=None):
        """Run launches.start unchanged and describe every outcome. Never picks a new ID."""
        try:
            got = launches.start(self.config, idem, key, task, wait, binding=binding, fanout=fanout)
            return {"result": "started", "replayed": got["replayed"], "launch": got["launch"]}
        except launches.Refused as refusal:
            out = {"result": refusal.result, "error": clean(str(refusal), 500, multiline=True)}
            if refusal.recovery:
                out["recovery"] = clean(refusal.recovery, 500)
            if refusal.result != "invalid":
                out["launch"] = launches.launch_id(idem)
            return out
        except OSError:
            return {"result": "uncertain", "launch": launches.launch_id(idem),
                    "error": "Storage could not be read or written.",
                    "recovery": "Check the same request again before any new run."}

    def answer(self, name, request_id, text):
        entry, receipt, _ = self.require_record(name)
        if not self.direct_answer(receipt):
            raise Gone()
        run = entry / "run"
        if not re.fullmatch(r"clr-[0-9a-f]{32}", request_id or "") or not text or not text.strip():
            raise Changed("Select the pending question and enter an answer.")
        # Simon checks the request under its lock. A stale reply cannot resume a later action.
        env = launches.child_env(self.config, receipt["template"])
        result = subprocess.run([self.simon, "answer", run, "--request", request_id, "--stdin"],
                                input=text.encode(), stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, env=env)
        if result.returncode:
            raise Changed(clean(result.stderr.decode("utf-8", "replace"), 300) or "Answer refused.")
        try:
            with (entry / "resume.log").open("ab") as log:
                subprocess.Popen([self.simon, "resume", run, "--after-answer", request_id],
                                 cwd=entry, stdin=subprocess.DEVNULL, stdout=log, stderr=log,
                                 env=env, start_new_session=True)
        except OSError:
            raise Failed("Answer saved. Check the run with Simon before resuming.")
        return {"answered": True}
