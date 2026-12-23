"""Forward Ollama's /api/chat to 127.0.0.1:11434 and save every request and reply.

Point IceAge's agents at http://127.0.0.1:11535 (provider "ollama"). Each call is written to
captures/<n>.json with the exact system prompt and user input IceAge sent, so the same input can be
replayed to other models by bench.py.

usage: python -I record_proxy.py <captures-dir> [port]
"""
import json
import sys
import time
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

OUT = Path(sys.argv[1])
OUT.mkdir(parents=True, exist_ok=True)
PORT = int(sys.argv[2]) if len(sys.argv) > 2 else 11535
UPSTREAM = "http://127.0.0.1:11434"


class H(BaseHTTPRequestHandler):
    def _forward(self, method):
        n = int(self.headers.get("content-length") or 0)
        body = self.rfile.read(n) if n else None
        req = urllib.request.Request(UPSTREAM + self.path, data=body, method=method,
                                     headers={"content-type": "application/json"})
        t0 = time.time()
        try:
            with urllib.request.urlopen(req, timeout=3600) as r:
                status, raw = r.status, r.read()
        except urllib.error.HTTPError as e:
            status, raw = e.code, e.read()
        if self.path.startswith("/api/chat") and body:
            rec = {"at": time.strftime("%Y-%m-%dT%H:%M:%S"), "seconds": round(time.time() - t0, 1),
                   "status": status, "request": json.loads(body)}
            try:
                rec["reply"] = json.loads(raw)
            except ValueError:
                rec["reply_raw"] = raw.decode(errors="replace")
            (OUT / f"{int(time.time() * 1000)}.json").write_text(json.dumps(rec, indent=2))
        self.send_response(status)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)

    def do_POST(self):
        self._forward("POST")

    def do_GET(self):
        self._forward("GET")

    def log_message(self, *a):
        pass


ThreadingHTTPServer(("127.0.0.1", PORT), H).serve_forever()
