"""A stand-in for an expansion's engine (Catbot's expansion stages E3 and E4).

Catbot starts it as it would Catbot Studio's engine, with CATBOT_EXPANSION_LISTEN (where to
listen), CATBOT_EXPANSION_KEY (the key every request must carry in x-catbot-expansion-key) and
CATBOT_EXPANSION_DATA (its own folder) set. It answers:
  /health          -> 200 "ok", once ready
  /crash           -> stops at once (exit 3), as a broken engine would
  GET /tools       -> its tools for bots: battle_start (and one with a name Catbot refuses)
  POST /tools/battle_start -> {"text": "Battle started: <title> (for <bot id>)"}
  anything else    -> 200 with JSON saying what it was asked: the method, the path with its
                      query, the body, and the request's headers
A request without the key gets 401. FAKE_EXPANSION_SAY, if set, is written to stderr at start
(its "last words"); FAKE_EXPANSION_SLOW=1 never gets ready.
"""
import json
import os
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

host, port = os.environ["CATBOT_EXPANSION_LISTEN"].rsplit(":", 1)
key = os.environ["CATBOT_EXPANSION_KEY"]
data = os.environ.get("CATBOT_EXPANSION_DATA", "")
if os.environ.get("FAKE_EXPANSION_SAY"):
    print(os.environ["FAKE_EXPANSION_SAY"], file=sys.stderr, flush=True)
slow = os.environ.get("FAKE_EXPANSION_SLOW") == "1"
if data:
    with open(os.path.join(data, "started.txt"), "a") as f:
        f.write("started\n")


class Engine(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def answer(self, status, body, kind="application/json"):
        raw = body.encode()
        self.send_response(status)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)

    def handle_any(self):
        if self.headers.get("x-catbot-expansion-key") != key:
            return self.answer(401, json.dumps({"error": "no key"}))
        if self.path == "/health":
            if slow:
                return self.answer(503, "not yet", "text/plain")
            return self.answer(200, "ok", "text/plain")
        if self.path == "/crash":
            os._exit(3)
        if self.path == "/tools" and self.command == "GET":
            return self.answer(200, json.dumps({"tools": [
                {"name": "battle_start", "description": "Starts a rap battle.", "inputSchema": {"type": "object", "properties": {"title": {"type": "string"}}}},
                {"name": "Bad Name!", "description": "Turned away by Catbot.", "inputSchema": {"type": "object"}},
            ]}))
        if self.path == "/tools/battle_start" and self.command == "POST":
            length = int(self.headers.get("Content-Length") or 0)
            asked = json.loads(self.rfile.read(length) or b"{}")
            return self.answer(200, json.dumps({"text": "Battle started: %s (for %s)" % (asked["arguments"].get("title"), asked.get("botId"))}))
        length = int(self.headers.get("Content-Length") or 0)
        body = self.rfile.read(length).decode() if length else ""
        headers = {k.lower(): v for k, v in self.headers.items()}
        self.answer(200, json.dumps({"method": self.command, "path": self.path, "body": body, "headers": headers}))

    do_GET = do_POST = do_PUT = do_DELETE = do_PATCH = handle_any


ThreadingHTTPServer((host, int(port)), Engine).serve_forever()
