"""Optional local chat adapter. The CLI owns every workflow decision."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import select
import subprocess
import sys
import time

import workspace


def emit(**message):
    print(json.dumps(message, ensure_ascii=False), flush=True)


def display(text):
    return "".join(c if c.isprintable() or c in "\n\t" else " " for c in text)


class Run:
    def __init__(self, simon, label, directory, strict=True):
        self.simon = simon
        self.label = label
        self.path = Path(directory).resolve(strict=strict)
        self.prefix = hashlib.sha256(os.fsencode(self.path)).hexdigest()[:24] + "."
        self.last = None
        self.child = None

    def status(self):
        data = subprocess.check_output([self.simon, "status", self.path],
                                       stdin=subprocess.DEVNULL, timeout=10)
        return json.loads(data)

    def event(self, key, text):
        emit(type="request", id=self.prefix + key, kind="event",
             author="Simon · " + self.label, text=text)

    def refresh(self):
        if self.child and self.child.poll() is not None:
            if self.child.returncode:
                self.event(self.last_resume + ".failed",
                           "Resume exited with an error. Inspect the run before continuing.")
            self.child = None
        record = self.status()
        state = record["state"]
        status = state["status"]
        question = state.get("pending_clarification")
        key = (status, record["next_action"], question and question["request_id"])
        if key == self.last:
            return
        self.last = key
        if status == "awaiting_clarification":
            role = display(question["role"]).splitlines()[0]
            emit(type="request", kind="question", id=self.prefix + question["request_id"],
                 author=(self.label + " · " + role)[:80],
                 text=display(question["question"]) + "\n\nReply to resume this role.")
        elif status in ("complete", "awaiting_approval", "stopped"):
            text = {"complete": "Run complete.", "stopped": "Run stopped. Inspect the run.",
                    "awaiting_approval": "Waiting for separate approval in Simon."}[status]
            self.event(f'{record["next_action"]}.{status}', text)

    def recorded(self, request, text):
        # Simon drops answers from active state on stage advance. The audit receipt
        # can confirm an old delivery, but never authorizes another dispatch.
        digest = hashlib.sha256(text.encode()).hexdigest()
        with (self.path / "events.jsonl").open("rb") as events:
            for line in events:
                try:
                    event = json.loads(line)
                except ValueError:
                    continue
                if (event.get("event") == "clarification_answered"
                        and event.get("request_id") == request
                        and event.get("answer_sha256") == digest):
                    return True
        return False

    def answer(self, message):
        request = message["id"].removeprefix(self.prefix)
        if not re.fullmatch(r"clr-[0-9a-f]{32}", request):
            return
        text = message["text"]
        record = self.status()
        state = record["state"]
        pending = state.get("pending_clarification") or {}
        if pending.get("request_id") == request:
            result = subprocess.run([self.simon, "answer", self.path, "--request", request,
                                     "--stdin"], input=text.encode(), stdout=subprocess.DEVNULL)
            if result.returncode:
                self.event(request + ".refused",
                           "Simon refused the reply. Inspect the run and reconnect to retry.")
                return
        else:
            # A reconnect can fall between saving an answer and starting resume.
            answers = state.get("clarifications", [])
            last = answers[-1] if answers else {}
            if not (last.get("request_id") == request and last["answer"] == text
                    and state["status"] == "ready"
                    and last["action_id"] == f'action-{record["next_action"] - 1}'):
                if self.recorded(request, text):
                    emit(type="ack", id=message["id"])
                else:
                    self.event(request + ".stale", "Reply does not match a pending question.")
                return
        if not self.child or self.child.poll() is not None:
            # The CLI checks the request again under its run lock. A closed chat
            # must not kill the controller or leave its output attached to our pipe.
            self.last_resume = request
            self.child = subprocess.Popen(
                [self.simon, "resume", self.path, "--after-answer", request],
                stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL, start_new_session=True)
        emit(type="ack", id=message["id"])


class Launched(Run):
    """A run registered by workspace.start. Identity is its canonical run path, as for --run;
    one unreadable run is reported once and retried, never fatal to the others."""

    def __init__(self, simon, entry, request):
        super().__init__(simon, f'{request["workflow"]}:{request["id"]}'[:60], entry / "run", strict=False)
        self.entry = entry
        self.workflow = request["workflow"]
        self.announced = False
        self.done = False
        self.failures = 0
        self.reported = None
        self.retry_at = 0

    def refresh(self):
        if self.done or time.time() < self.retry_at:
            return
        try:
            self.observe()
            self.failures, self.reported = 0, None
        except Exception as error:
            self.failures += 1
            if self.failures >= 3:
                self.retry_at = time.time() + 30
                if self.reported != str(error):
                    self.reported = str(error)
                    self.event("error", "Cannot read this run's status. Inspect the run directory.")

    def observe(self):
        if not (self.path / "state.json").exists():
            launch = workspace.read_json(self.entry / "launch.json") or {}
            if launch.get("state") == "failed":
                self.event("start.failed", "Simon did not start this run. Check its launch log.")
                self.done = True
            return
        if not self.announced:
            self.event("started", "Started workflow " + self.workflow + ".")
            self.announced = True
        super().refresh()
        if self.last and self.last[0] in ("complete", "stopped"):
            self.done = True

    def answer(self, message):
        try:
            super().answer(message)
        except Exception:
            self.event("answer.error", "Could not deliver the reply. Inspect the run and retry.")


class Workspace:
    """Follows only runs that workspace.start registered in this workspace's private storage."""

    def __init__(self, simon, config):
        self.simon, self.config = simon, config
        self.dir = config["storage"] / "launches"
        self.seen = set()

    def discover(self, runs):
        try:
            names = [e.name for e in os.scandir(self.dir) if e.is_dir(follow_symlinks=False)]
        except FileNotFoundError:
            return
        for name in names:
            if name in self.seen or not re.fullmatch(r"[0-9a-f]{32}", name):
                continue
            entry = self.dir / name
            request = workspace.read_json(entry / "request.json")
            if not (isinstance(request, dict) and all(isinstance(request.get(k), str)
                                                      for k in ("id", "workflow", "chat"))):
                if (entry / "request.json").exists():  # present but unreadable or malformed: say so once
                    self.seen.add(name)
                    emit(type="request", id=name[:24] + ".unreadable", kind="event", author="Simon",
                         text="A registered launch record is unreadable and is ignored.")
                continue  # still being created
            self.seen.add(name)
            if request["chat"] != self.config["chat"] or workspace.launch_id(request["id"]) != name:
                continue
            run = Launched(self.simon, entry, request)
            runs[run.prefix] = run


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--simon", type=Path, help="required unless --workspace supplies it")
    parser.add_argument("--run", nargs=2, action="append", default=[],
                        metavar=("LABEL", "DIRECTORY"))
    parser.add_argument("--workspace", type=Path, help="workspace config; follows runs started with workspace.py")
    parser.add_argument("--chat", help="chat ID of this binding; must match the workspace config")
    args = parser.parse_args()
    if not args.run and not args.workspace:
        parser.error("give --workspace and/or --run")
    follow = None
    if args.workspace:
        try:
            config = workspace.load_config(args.workspace)
        except workspace.Refused as refusal:
            parser.error(str(refusal))
        if args.chat != config["chat"]:
            parser.error("--chat must equal the workspace config's chat")
        args.simon = args.simon or config["simon"]
        follow = Workspace(args.simon.resolve(strict=True), config)
    if not args.simon:
        parser.error("--simon is required with --run")
    runs = {}
    for label, path in args.run:
        if not re.fullmatch(r"[A-Za-z0-9._-]{1,40}", label):
            parser.error("use a short, distinct label for each run")
        run = Run(args.simon.resolve(strict=True), label, path)
        if run.prefix in runs or any(r.label == label for r in runs.values()):
            parser.error("duplicate run or label")
        runs[run.prefix] = run

    # Unbuffered reads keep a hello and several replayed answers in one pipe
    # write from getting stranded behind select().
    with os.fdopen(0, "rb", buffering=0, closefd=False) as pipe:
        if json.loads(pipe.readline()) != {"type": "hello", "protocol": 1}:
            raise SystemExit("unsupported chat protocol")
        while True:
            if follow:
                follow.discover(runs)
            for run in list(runs.values()):
                run.refresh()
            if select.select([pipe], [], [], 2)[0]:
                line = pipe.readline()
                if not line:
                    return
                message = json.loads(line)
                if message["type"] == "answer":
                    prefix, _, _ = message["id"].partition(".")
                    if run := runs.get(prefix + "."):
                        run.answer(message)


if __name__ == "__main__":
    main()
