# cardinal-back

Container hosting on top of Coolify. Users sign in with GitHub or Google, pick a repo, and get
`https://<name>.apps.<your-domain>`, with a live build flowchart and logs that never mention Coolify.

The Cardinal back end: one Rust binary (about 8 MB, about 9 MB of RAM in use) serving the JSON API,
live deploy streams and GitHub webhooks. The panel is in `cardinal-front`; Sozu, TLS and WireGuard
are in `cardinal-proxy`.

```
browser ──HTTPS──> Sozu (edge VM) ──> cardinal-back (127.0.0.1:8080)  /api, /webhooks
                       │          └──> cardinal-front (127.0.0.1:8081) panel
                       │                    ├── Supabase  (sign-in, user accounts)
                       │                    ├── MySQL     (Cardinal records + users' databases)
                       │                    └── Coolify   (builds and runs everything, never shown)
                       └──WireGuard──> Traefik on the apps VM ──> user containers
```

## What works now

- **Sign-in**: Supabase OAuth (GitHub, Google). The API checks Supabase access tokens (JWKS or the
  legacy HS256 secret).
- **Projects**: create from `owner/repo` + branch + build type (Nixpacks or Dockerfile) + port.
  Cardinal checks that its GitHub App is installed on the repo and that the user has write access,
  then creates the app in the user's own Coolify project with a 256 MB / 0.5 CPU limit.
- **Deploys**: on every push (GitHub webhook, signature checked) or from the "Deploy now" button.
- **Live flowchart**: Clone → Detect → Build → Push → Start → Health check → Live, updated over a
  WebSocket as log lines arrive.
- **Filtered logs**: hidden and helper lines dropped, every "coolify" rewritten, Coolify's paths and
  ids replaced, and the values of the user's environment variables masked. The build log and the
  app's runtime logs both go through this filter.
- **Environment variables**: write-only from the panel (values are never sent back to the browser).
- **Databases**: one MySQL database per user (`u_xxxxxxxxxxxx`, access to that database only,
  10 connections max) and one Redis container per user (48 MB). Credentials are shown once; MySQL
  passwords can be rotated.
- **Storage meter**: MySQL size is measured now. Volume usage needs the quota agent (see below).

## Not done yet

- **Quota agent on the apps VM**: XFS project quotas for the 2 GB volume limit and the report that
  feeds the storage meter. This waits for the Proxmox setup.
- **MongoDB** (shared instance with a database per user).
- **Custom domains**, **billing / plans**, **sleeping free-tier apps**.
- **Admin page** for you to see all users and apps.

## Run it

### 1. MySQL

Run `deploy/cardinal.sql` as root on the MySQL server (change both passwords first). It creates the
`cardinal` schema and a `cardinal_provisioner` account that can only create and drop databases named
`u_...` and their users. Cardinal creates its tables itself on first start.

### 2. Supabase

- Authentication → Providers: turn on **GitHub** and **Google**.
- Authentication → URL configuration: add `https://<your-domain>` to the redirect URLs.
- Settings → API: copy the project URL and the anon key into the env file.

### 3. GitHub App (named Cardinal, owned by you)

- Webhook URL: `https://<your-domain>/webhooks/github`, with a random secret.
- Permissions: Contents **read**, Metadata **read**. Events: **Push**.
- Generate a private key and save it as `/etc/cardinal/github-app.pem` (chmod 600).
- Add the same App to Coolify (Sources → GitHub App → add existing) so Coolify can clone with it.
  Copy its uuid from Coolify into `COOLIFY_GITHUB_APP_UUID`. Keep the App's webhook pointing at
  Cardinal, not Coolify: Cardinal receives the pushes and starts the deploys.

### 4. Coolify

- Keys & Tokens → API tokens: create a token with write access → `COOLIFY_TOKEN`.
- Servers → the apps server → copy its uuid → `COOLIFY_SERVER_UUID`.

### 5. Edge VM

```bash
cargo build --release
sudo install -m 755 target/release/cardinal-back /usr/local/bin/
sudo useradd --system --no-create-home cardinal
sudo mkdir -p /etc/cardinal && sudo cp deploy/cardinal.env.example /etc/cardinal/cardinal.env
sudo chmod 600 /etc/cardinal/* && sudo chown cardinal /etc/cardinal/*
sudo cp deploy/cardinal-back.service /etc/systemd/system/
sudo systemctl enable --now cardinal-back
```

Then set up `cardinal-front` and `cardinal-proxy` (Sozu, certificate, WireGuard).

## Tests

```bash
cargo test                       # log filter, flowchart, webhook signature, name rules
```

`tests/e2e/` runs the whole API against a real MySQL with fake Supabase, Coolify and GitHub
(35 checks: sign-in, ownership, project creation, live stream, log filtering, webhook, databases).
See `tests/e2e/README.md`.
