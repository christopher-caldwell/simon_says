"""Authenticated loopback server. Only workspace sessions accept operations."""
import hmac
import http.server
import json
from pathlib import Path
import re
import secrets
import socketserver
from urllib.parse import parse_qs, urlsplit

import launches
from viewer import Changed, Failed, Gone, clean
from workspace_view import WorkspacePanel

WEB_DIR = Path(__file__).resolve().parent / "panel_web"
ASSETS = {n: (WEB_DIR / n).read_bytes() for n in
          ("index.html", "app.js", "app.css", "map.js", "map.css", "graph.js", "fan.js", "fan.css")}


class Server(socketserver.ThreadingMixIn, http.server.HTTPServer):
    daemon_threads = True
    allow_reuse_address = False


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.0"
    server_version = "SimonPanel"
    sys_version = ""
    timeout = 60

    def log_message(self, *args):
        pass

    def send(self, status, body, ctype):
        self.send_response(status)
        for k, v in (("Content-Type", ctype), ("Content-Length", str(len(body))), ("Cache-Control", "no-store"),
                     ("X-Content-Type-Options", "nosniff"), ("X-Frame-Options", "DENY"),
                     ("Referrer-Policy", "no-referrer"), ("Cross-Origin-Resource-Policy", "same-origin"),
                     ("Content-Security-Policy", "default-src 'none'; script-src 'self'; style-src 'self'; "
                      "connect-src 'self'; img-src 'none'; font-src 'none'; base-uri 'none'; "
                      "form-action 'none'; frame-ancestors 'none'")):
            self.send_header(k, v)
        self.end_headers()
        self.wfile.write(body)

    def json(self, status, obj):
        self.send(status, json.dumps(obj, ensure_ascii=False).encode(), "application/json; charset=utf-8")

    def fail(self, status, text):
        self.json(status, {"error": text})

    def api_ok(self, post):
        srv = self.server
        if self.headers.get("Host") != srv.expected_host:
            return self.fail(403, "Forbidden") or False
        token = self.headers.get("X-Panel-Secret", "")
        origin = self.headers.get("Origin")
        if not hmac.compare_digest(token.encode(), srv.secret.encode()) or \
                (post and origin != srv.expected_origin) or (origin is not None and origin != srv.expected_origin):
            return self.fail(403, "Forbidden") or False
        return True

    def guarded(self, fn, *args):
        try:
            return fn(*args)
        except Gone:
            self.fail(404, "That run is not available in this workspace.")
        except Changed as error:
            self.fail(409, str(error))
        except Failed as error:
            self.fail(502, str(error))
        except Exception:
            self.fail(500, "Unexpected panel error.")

    def do_GET(self):
        srv = self.server
        if self.headers.get("Host") != srv.expected_host:
            return self.fail(403, "Forbidden")
        url = urlsplit(self.path)
        if url.path == "/":
            return self.send(200, ASSETS["index.html"].replace(b"__SECRET__", srv.secret.encode() if srv.out else b""),
                             "text/html; charset=utf-8")
        if url.path in ("/app.js", "/app.css", "/map.js", "/map.css", "/graph.js", "/fan.js", "/fan.css"):
            ctype = "text/javascript; charset=utf-8" if url.path.endswith("js") else "text/css; charset=utf-8"
            return self.send(200, ASSETS[url.path[1:]], ctype)
        if not url.path.startswith("/api/"):
            return self.fail(404, "Not found.")
        if not self.api_ok(False):
            return
        query = parse_qs(url.query)
        if srv.out and url.path == "/api/focus":
            return self.json(200, srv.panel.focus_info())
        if url.path == "/api/state":
            return self.guarded(lambda: self.json(200, srv.panel.info()))
        if url.path == "/api/runs":
            return self.guarded(lambda: self.json(200, srv.panel.runs()))
        if url.path == "/api/run":
            return self.guarded(lambda: self.json(200, srv.panel.detail((query.get("launch") or [""])[0])))
        self.fail(404, "Not found.")

    def do_POST(self):
        self.fail(403, "This run is read-only.")


def local_server(panel, handler=Handler, out=None):
    server = Server(("127.0.0.1", 0), handler)
    server.secret = secrets.token_hex(32)
    server.expected_host = f"127.0.0.1:{server.server_address[1]}"
    server.expected_origin = "http://" + server.expected_host
    server.out, server.panel = out, panel
    return server


MAX_BODY = 160 * 1024
ATTEMPT = re.compile(r"panel-[0-9a-f]{32}")


class WorkspaceHandler(Handler):
    def body(self):
        if not (self.headers.get("Content-Type") or "").lower().startswith("application/json"):
            self.fail(415, "Expected JSON.")
            return None
        try:
            length = int(self.headers.get("Content-Length", ""))
        except ValueError:
            self.fail(411, "Length required.")
            return None
        if not 0 < length <= MAX_BODY:
            self.fail(413, "Bad request size.")
            return None
        try:
            value = json.loads(self.rfile.read(length).decode("utf-8"))
        except (ValueError, UnicodeError):
            self.fail(400, "Bad JSON.")
            return None
        if not isinstance(value, dict):
            self.fail(400, "Bad JSON.")
            return None
        return value

    def do_POST(self):
        srv = self.server
        path = urlsplit(self.path).path
        if self.headers.get("Host") != srv.expected_host or not path.startswith("/api/"):
            return self.fail(403 if self.headers.get("Host") != srv.expected_host else 404, "Forbidden")
        if not self.api_ok(True):
            return
        data = self.body()
        if data is None:
            return
        return self.guarded(self.dispatch, path, data)

    def dispatch(self, path, data):
        try:
            return self.workspace_action(path, data)
        except launches.Refused as refusal:
            self.json(200, {"result": refusal.result, "error": clean(str(refusal), 500)})

    def workspace_action(self, path, data):
        panel = self.server.panel

        def text(key, limit=200):
            value = data.get(key)
            return value if isinstance(value, str) and len(value) <= limit else None

        name, focus = text("launch", 40), data.get("focus")
        if name in panel.observed:
            return self.fail(403, "This run is read-only.")
        if path == "/api/attempt":
            return self.json(200, {"id": panel.attempt()})
        if path == "/api/start":
            task = data.get("task")
            attempt, key = text("attempt"), text("workflow", 80)
            if not (attempt and ATTEMPT.fullmatch(attempt) and key and isinstance(task, str)):
                return self.fail(400, "Bad start request.")
            try:
                raw = task.encode("utf-8")
            except UnicodeEncodeError:
                return self.fail(400, "The task is not valid text.")
            result = panel.start(attempt, key, raw, data.get("chat"), focus, data.get("fanout"))
            if result["result"] == "started" and not result["replayed"]:
                self.started(result, data, focus)
            return self.json(200, result)
        if path == "/api/check":
            return self.json(200, panel.check(name))
        if path == "/api/answer":
            return self.json(202, panel.answer(name, text("request"), text("answer", 32768)))
        if panel.allow_review:
            if path == "/api/review":
                return self.json(200, panel.review(name, text("id")))
            if path == "/api/approve":
                return self.json(202, panel.approve(name, data))
        return self.extra_action(path, data, name, focus, text)

    def extra_action(self, path, data, name, focus, text):
        self.fail(404, "Not found.")

    def started(self, result, data, focus):
        pass
