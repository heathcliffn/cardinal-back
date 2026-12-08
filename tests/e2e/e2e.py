import json, time, hmac, hashlib, uuid, subprocess, sys
import jwt, requests, websocket

B = "http://127.0.0.1:8080"
def token(sub):
    now = int(time.time())
    return jwt.encode({"sub": sub, "email": "a@b.c", "aud": "authenticated", "iss": "http://127.0.0.1:9999/auth/v1",
                       "iat": now, "exp": now + 3600}, "testsecret", algorithm="HS256")
A = uuid.uuid4().hex[:8] + "-0000-4000-8000-000000000000"
OTHER = str(uuid.uuid4())
H = {"Authorization": f"Bearer {token(A)}"}
HO = {"Authorization": f"Bearer {token(OTHER)}"}
ok = 0
def check(name, cond, extra=""):
    global ok
    print(("PASS " if cond else "FAIL ") + name, extra if not cond else "")
    if cond: ok += 1
    else: sys.exit(1)

r = requests.get(f"{B}/api/projects"); check("no token -> 401", r.status_code == 401)
bad = jwt.encode({"sub": A, "aud": "authenticated", "iss": "http://127.0.0.1:9999/auth/v1", "exp": int(time.time())+60}, "wrong", algorithm="HS256")
r = requests.get(f"{B}/api/projects", headers={"Authorization": f"Bearer {bad}"}); check("wrong signature -> 401", r.status_code == 401)
r = requests.get(f"{B}/api/me", headers=H); check("me has github login", r.json().get("github_login") == "octo", r.text)

r = requests.post(f"{B}/api/projects", headers=H, json={"slug": "Bad Name", "repo": "acme/shop", "branch": "main"})
check("bad slug rejected", r.status_code == 400)
r = requests.post(f"{B}/api/projects", headers=H, json={"slug": "other", "repo": "acme/other", "branch": "main"})
check("app not installed -> install link", r.status_code == 400 and "github.com/apps/cardinal-test" in r.text, r.text)
r = requests.post(f"{B}/api/projects", headers=H, json={"slug": "my-shop", "repo": "acme/shop", "branch": "main", "port": 3000})
check("create project", r.status_code == 200, r.text)
p = r.json(); pid = p["id"]
check("url uses apps domain", p["url"] == "https://my-shop.apps.example.mn")
check("coolify uuid not exposed", "app999" not in r.text)
app = requests.get("http://127.0.0.1:9999/debug").json()["last_app"]
check("coolify app: domain, limits, auto-deploy off",
      app["domains"] == "http://my-shop.apps.example.mn" and app["limits_memory"] == "256m" and app["is_auto_deploy_enabled"] is False
      and app["github_app_uuid"] == "gha1" and app["project_uuid"] == "proj111", app)
r = requests.post(f"{B}/api/projects", headers=HO, json={"slug": "my-shop", "repo": "acme/shop", "branch": "main"})
check("duplicate slug -> 409", r.status_code == 409, r.text)
r = requests.get(f"{B}/api/projects/{pid}", headers=HO); check("other user cannot see project", r.status_code == 404)

r = requests.put(f"{B}/api/projects/{pid}/env", headers=H, json={"vars": [{"key": "1BAD", "value": "x"}]})
check("bad env key rejected", r.status_code == 400)
r = requests.put(f"{B}/api/projects/{pid}/env", headers=H, json={"vars": [{"key": "DATABASE_URL", "value": "s3cr3tvalue"}]})
check("set env", r.status_code == 200, r.text)
r = requests.get(f"{B}/api/projects/{pid}/env", headers=H)
check("env list hides values", r.json() == [{"id": "env1", "key": "DATABASE_URL"}], r.text)

r = requests.post(f"{B}/api/projects/{pid}/deploy", headers=H); check("deploy", r.status_code == 200, r.text)
did = r.json()["deployment_id"]
ws = websocket.create_connection(f"ws://127.0.0.1:8080/api/deployments/{did}/stream", timeout=30)
ws.send(json.dumps({"token": token(A)}))
lines, steps, status = [], None, None
while True:
    try: m = json.loads(ws.recv())
    except Exception: break
    if m["type"] == "snapshot": lines = m["lines"]; steps = m["steps"]; status = m["status"]
    if m["type"] == "lines": lines += m["lines"]
    if m["type"] == "steps": steps = m["steps"]
    if m["type"] == "status": status = m["status"]
    if status in ("live", "failed"): break
text = "\n".join(l["text"] for l in lines)
print("---- streamed log ----\n" + text + "\n----------------------")
print("steps:", [(s["name"], s["status"]) for s in steps])
check("final status live", status == "live", status)
check("no 'coolify' anywhere in streamed log", "coolify" not in text.lower() and "coollabsio" not in text.lower())
check("secret masked", "s3cr3tvalue" not in text)
check("hidden lines dropped", "cat /workspace/.env" not in text and ".env'" not in text)
check("all steps done or skipped", all(s["status"] in ("done", "skipped") for s in steps))
check("push skipped, build done", dict((s["name"], s["status"]) for s in steps)["push"] == "skipped")

# Late viewer gets stored log; other user gets 'not found'
ws = websocket.create_connection(f"ws://127.0.0.1:8080/api/deployments/{did}/stream", timeout=10)
ws.send(json.dumps({"token": token(OTHER)})); m = json.loads(ws.recv())
check("other user cannot stream", m.get("type") == "error")
r = requests.get(f"{B}/api/projects/{pid}/deployments", headers=H)
check("deployment recorded as live", r.json()[0]["status"] == "live", r.text)
r = requests.get(f"{B}/api/projects/{pid}/runtime-logs", headers=H)
check("runtime logs scrubbed", "coolify" not in r.text.lower() and "listening" in r.text, r.text)

body = json.dumps({"ref": "refs/heads/main", "after": "abcdef1", "repository": {"full_name": "acme/shop"}}).encode()
sig = "sha256=" + hmac.new(b"whsec", body, hashlib.sha256).hexdigest()
r = requests.post(f"{B}/webhooks/github", data=body, headers={"X-GitHub-Event": "push", "X-Hub-Signature-256": "sha256=00"})
check("webhook bad signature -> 401", r.status_code == 401)
r = requests.post(f"{B}/webhooks/github", data=body, headers={"X-GitHub-Event": "push", "X-Hub-Signature-256": sig})
check("webhook push starts deploy", r.status_code == 200 and len(r.json()["deployments"]) == 1, r.text)

r = requests.post(f"{B}/api/databases", headers=H, json={"kind": "mysql"}); check("create mysql", r.status_code == 200, r.text)
url = r.json()["url"]; user = url.split("//")[1].split(":")[0]; pw = url.split(":")[2].split("@")[0]
out = subprocess.run(["docker", "exec", "cmysql", "mysql", f"-u{user}", f"-p{pw}", user, "-e",
                      "CREATE TABLE t (id int); INSERT INTO t VALUES (1); SHOW DATABASES;"], capture_output=True, text=True)
check("user can use own db and sees only it", out.returncode == 0 and "cardinal" not in out.stdout.split(), out.stdout + out.stderr)
r = requests.post(f"{B}/api/databases", headers=H, json={"kind": "mysql"}); check("second mysql -> 409", r.status_code == 409)
r = requests.post(f"{B}/api/databases/mysql/rotate", headers=H); check("rotate password", r.status_code == 200)
r = requests.get(f"{B}/api/usage", headers=H); check("usage reports mysql bytes", r.json()["mysql_bytes"] > 0, r.text)
r = requests.post(f"{B}/api/databases", headers=H, json={"kind": "redis"})
check("create redis", r.status_code == 200 and r.json()["url"].startswith("redis://default:"), r.text)
r = requests.get(f"{B}/api/databases", headers=H); check("list databases", len(r.json()) == 2, r.text)
r = requests.delete(f"{B}/api/databases/mysql", headers=H); check("delete mysql", r.status_code == 200)
r = requests.delete(f"{B}/api/projects/{pid}", headers=H); check("delete project", r.status_code == 200)
print(f"\n{ok} checks passed")
