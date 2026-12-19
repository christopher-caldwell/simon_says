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


def emit(**message):
    print(json.dumps(message, ensure_ascii=False), flush=True)


def display(text):
    return "".join(c if c.isprintable() or c in "\n\t" else " " for c in text)


class Run:
    def __init__(self, simon, label, directory):
        self.simon = simon
        self.label = label
        self.path = Path(directory).resolve(strict=True)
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


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--simon", required=True, type=Path)
    parser.add_argument("--run", nargs=2, action="append", required=True,
                        metavar=("LABEL", "DIRECTORY"))
    args = parser.parse_args()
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
            for run in runs.values():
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
