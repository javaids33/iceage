"""Reference IceAge HTTP plugin (Python standard library only).

Run:  MY_SERVICE_TOKEN=dev python server.py
Test: iceage plugins test .   (with this server running)
"""
import json
import os
from http.server import BaseHTTPRequestHandler, HTTPServer

TOKEN = os.environ.get("MY_SERVICE_TOKEN", "dev")


def handle(action, inputs, context):
    if action == "health_check":
        return {"status": "passed", "logs": ["ready"], "checks": []}
    if action == "check":
        rows = (inputs.get("data") or {}).get("rows") or []
        need = int(inputs.get("min_rows", 1))
        ok = len(rows) >= need
        return {
            "status": "passed" if ok else "failed",
            "logs": [f"{len(rows)} rows (need {need}) for {context.get('targets', '')}"],
            "artifacts": {"rows": len(rows)},
            "checks": [{"name": "min_rows", "ok": ok, "detail": f"{len(rows)} >= {need}"}],
        }
    raise KeyError(action)


class Handler(BaseHTTPRequestHandler):
    def do_POST(self):
        if self.headers.get("Authorization") != f"Bearer {TOKEN}":
            self.send_response(401)
            self.end_headers()
            return
        req = json.loads(self.rfile.read(int(self.headers.get("Content-Length", 0))))
        params = req.get("params", {})
        try:
            body = {"jsonrpc": "2.0", "id": req.get("id"),
                    "result": handle(params.get("action"), params.get("inputs") or {},
                                     params.get("context") or {})}
        except KeyError as e:
            body = {"jsonrpc": "2.0", "id": req.get("id"),
                    "error": {"code": -32601, "message": f"unknown action {e}"}}
        out = json.dumps(body).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(out)))
        self.end_headers()
        self.wfile.write(out)

    def log_message(self, *args):
        pass


if __name__ == "__main__":
    HTTPServer(("127.0.0.1", int(os.environ.get("PORT", "8787"))), Handler).serve_forever()
