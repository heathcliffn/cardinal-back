# Fake Supabase + Coolify + GitHub for an end-to-end run of Cardinal.
import json, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import urlparse, parse_qs

STATE = {"deploys": {}, "envs": {}, "calls": []}
LOG_SCRIPT = [
    ("Starting deployment of acme/shop:main to localhost.", False),
    ("Preparing container with helper image: ghcr.io/coollabsio/coolify-helper:1.0.8.", False),
    ("docker exec abc sh -c 'cat /artifacts/dplxyz/.env'", True),
    ("Importing acme/shop:main (commit sha 1234567) to /artifacts/dplxyz.", False),
    ("Generating nixpacks configuration with: nixpacks plan -f toml /artifacts/dplxyz", False),
    ("Building docker image started.", False),
    ("#5 [stage-0 2/5] RUN npm ci  (DATABASE_URL=s3cr3tvalue)", False),
    ("Building docker image completed.", False),
    ("Rolling update started.", False),
    ("Waiting for healthcheck to pass on the new container.", False),
    ("Healthcheck status: healthy", False),
    ("New container started. Coolify proxy will route traffic now.", False),
    ("Rolling update completed.", False),
]

class H(BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def send(self, code, obj):
        b = json.dumps(obj).encode()
        self.send_response(code); self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(b))); self.end_headers(); self.wfile.write(b)
    def body(self):
        n = int(self.headers.get("Content-Length") or 0)
        return json.loads(self.rfile.read(n) or b"{}") if n else {}
    def handle_any(self, method):
        u = urlparse(self.path); p = u.path; q = parse_qs(u.query)
        STATE["calls"].append(f"{method} {p}")
        # Supabase
        if p == "/auth/v1/user":
            return self.send(200, {"id": "x", "identities": [{"provider": "github", "identity_data": {"user_name": "octo"}}]})
        # GitHub
        if p == "/repos/acme/shop/installation": return self.send(200, {"id": 42})
        if p == "/repos/acme/other/installation": return self.send(404, {})
        if p == "/app/installations/42/access_tokens": return self.send(201, {"token": "ghs_x"})
        if p == "/repos/acme/shop/collaborators/octo/permission": return self.send(200, {"permission": "admin"})
        # Coolify
        if p == "/api/v1/projects" and method == "POST": return self.send(201, {"uuid": "proj111"})
        if p == "/api/v1/applications/private-github-app":
            b = self.body(); STATE["last_app"] = b; return self.send(201, {"uuid": "app999"})
        if p == "/api/v1/deploy" and method == "POST":
            d = f"dpl{len(STATE['deploys'])+1}"; STATE["deploys"][d] = time.time()
            return self.send(200, {"deployments": [{"message": "queued", "resource_uuid": q["uuid"][0], "deployment_uuid": d}]})
        if p.startswith("/api/v1/deployments/"):
            d = p.rsplit("/", 1)[1]; age = time.time() - STATE["deploys"][d]
            n = min(len(LOG_SCRIPT), int(age * 3))
            logs = [{"output": t, "type": "stdout", "hidden": hid, "timestamp": "2026-12-08T03:00:00Z"} for t, hid in LOG_SCRIPT[:n]]
            status = "finished" if n == len(LOG_SCRIPT) and age > 5 else "in_progress"
            return self.send(200, {"status": status, "logs": json.dumps(logs), "commit": "1234567"})
        if p == "/api/v1/applications/app999/envs" and method == "GET":
            return self.send(200, [{"uuid": "env1", "key": "DATABASE_URL", "value": "s3cr3tvalue", "is_preview": False}])
        if p == "/api/v1/applications/app999/envs/bulk":
            STATE["envs"] = self.body(); return self.send(201, [])
        if p == "/api/v1/applications/app999/logs":
            return self.send(200, {"logs": "server listening on 3000\ncoolify-proxy says hi"})
        if p == "/api/v1/applications/app999" and method in ("DELETE", "PATCH"): return self.send(200, {"uuid": "app999"})
        if p == "/api/v1/databases/redis": return self.send(201, {"uuid": "redis123"})
        if p == "/debug": return self.send(200, STATE)
        return self.send(404, {"message": f"mock has no {method} {p}"})
    def do_GET(self): self.handle_any("GET")
    def do_POST(self): self.handle_any("POST")
    def do_PATCH(self): self.handle_any("PATCH")
    def do_DELETE(self): self.handle_any("DELETE")

ThreadingHTTPServer(("127.0.0.1", 9999), H).serve_forever()
