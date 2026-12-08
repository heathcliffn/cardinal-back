use std::{sync::LazyLock, time::Duration};

use axum::{
    body::Bytes,
    extract::{
        ws::{Message, WebSocket},
        Path, State, WebSocketUpgrade,
    },
    http::HeaderMap,
    response::IntoResponse,
    routing::{delete, get, post},
    Json, Router,
};
use regex::Regex;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{
    auth::User,
    coolify::NewApp,
    db,
    deploy::{self, Event},
    error::{AppError, AppResult},
    github::RepoAccess,
    logs::{self, Flow, LogLine, Scrubber, Step},
    provision, AppState,
};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/config", get(config))
        .route("/api/me", get(me))
        .route("/api/projects", get(list_projects).post(create_project))
        .route("/api/projects/{id}", get(get_project).patch(update_project).delete(delete_project))
        .route("/api/projects/{id}/env", get(list_env).put(set_env))
        .route("/api/projects/{id}/env/{env}", delete(delete_env))
        .route("/api/projects/{id}/deploy", post(deploy_project))
        .route("/api/projects/{id}/action/{action}", post(project_action))
        .route("/api/projects/{id}/deployments", get(list_deployments))
        .route("/api/projects/{id}/runtime-logs", get(runtime_logs))
        .route("/api/deployments/{id}/stream", get(stream))
        .route("/api/databases", get(list_databases).post(create_database))
        .route("/api/databases/{kind}", delete(delete_database))
        .route("/api/databases/{kind}/rotate", post(rotate_database))
        .route("/api/usage", get(usage))
        .route("/webhooks/github", post(github_webhook))
        .route("/healthz", get(|| async { "ok" }))
}

static SLUG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z][a-z0-9-]{1,30}[a-z0-9]$").unwrap());
static REPO: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_.-]{1,100}/[A-Za-z0-9_.-]{1,100}$").unwrap());
static BRANCH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9._/-]{1,200}$").unwrap());
static ENV_KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z_][A-Za-z0-9_]{0,127}$").unwrap());
const RESERVED: &[&str] = &["www", "api", "app", "admin", "panel", "mail", "status", "cardinal", "dashboard", "static"];
const BUILD_PACKS: &[&str] = &["nixpacks", "dockerfile"];
const STORAGE_LIMIT_BYTES: u64 = 2 * 1024 * 1024 * 1024;

async fn config(State(s): State<AppState>) -> Json<Value> {
    Json(json!({
        "supabase_url": s.cfg.supabase_url,
        "supabase_anon_key": s.cfg.supabase_anon_key,
        "apps_domain": s.cfg.apps_domain,
        "github_install_url": s.github.install_url(),
        "storage_limit_bytes": STORAGE_LIMIT_BYTES,
    }))
}

async fn me(State(s): State<AppState>, user: User) -> AppResult<Json<Value>> {
    let login = s.verifier.github_login(&s.cfg.supabase_anon_key, &user.token).await.ok().flatten();
    Ok(Json(json!({ "id": user.id, "email": user.email, "github_login": login })))
}

fn app_url(s: &AppState, slug: &str) -> String {
    format!("https://{slug}.{}", s.cfg.apps_domain)
}

fn project_json(s: &AppState, p: &db::Project) -> Value {
    let mut v = serde_json::to_value(p).unwrap_or_default();
    v["url"] = json!(app_url(s, &p.slug));
    v
}

async fn owned(s: &AppState, user: &User, id: i64) -> AppResult<db::Project> {
    db::project(&s.pool, &user.id, id).await?.ok_or(AppError::NotFound)
}

async fn list_projects(State(s): State<AppState>, user: User) -> AppResult<Json<Value>> {
    let ps = db::projects_for(&s.pool, &user.id).await?;
    Ok(Json(json!(ps.iter().map(|p| project_json(&s, p)).collect::<Vec<_>>())))
}

async fn get_project(State(s): State<AppState>, user: User, Path(id): Path<i64>) -> AppResult<Json<Value>> {
    let p = owned(&s, &user, id).await?;
    Ok(Json(project_json(&s, &p)))
}

#[derive(Deserialize)]
struct NewProject {
    slug: String,
    repo: String,
    branch: String,
    #[serde(default = "default_pack")]
    build_pack: String,
    #[serde(default = "default_port")]
    port: i32,
}

fn default_pack() -> String {
    "nixpacks".into()
}
fn default_port() -> i32 {
    3000
}

fn validate_settings(branch: &str, build_pack: &str, port: i32) -> AppResult<()> {
    if !BRANCH.is_match(branch) || branch.starts_with('-') || branch.contains("..") {
        return Err(AppError::BadRequest("That branch name is not valid.".into()));
    }
    if !BUILD_PACKS.contains(&build_pack) {
        return Err(AppError::BadRequest("Build type must be nixpacks or dockerfile.".into()));
    }
    if !(1..=65535).contains(&port) {
        return Err(AppError::BadRequest("Port must be between 1 and 65535.".into()));
    }
    Ok(())
}

/// The user's own Coolify project, created on first use.
async fn ensure_space(s: &AppState, user: &User) -> AppResult<String> {
    if let Some(uuid) = db::space_for(&s.pool, &user.id).await? {
        return Ok(uuid);
    }
    let name = format!("cardinal-{}", provision::db_name(&user.id).trim_start_matches("u_"));
    let uuid = s.coolify.create_project(&name).await?;
    db::insert_space(&s.pool, &user.id, &uuid).await?;
    Ok(uuid)
}

async fn create_project(State(s): State<AppState>, user: User, Json(req): Json<NewProject>) -> AppResult<Json<Value>> {
    let slug = req.slug.trim().to_lowercase();
    let repo = req.repo.trim().trim_end_matches(".git").to_string();
    if !SLUG.is_match(&slug) || RESERVED.contains(&slug.as_str()) {
        return Err(AppError::BadRequest(
            "Name must be 3 to 32 lowercase letters, numbers or dashes, starting with a letter.".into(),
        ));
    }
    if !REPO.is_match(&repo) {
        return Err(AppError::BadRequest("Repository must look like owner/name.".into()));
    }
    validate_settings(&req.branch, &req.build_pack, req.port)?;
    if db::count_projects(&s.pool, &user.id).await? >= s.cfg.max_projects_per_user {
        return Err(AppError::BadRequest(format!(
            "Your plan allows {} projects. Delete one to add another.",
            s.cfg.max_projects_per_user
        )));
    }
    if db::slug_taken(&s.pool, &slug).await? {
        return Err(AppError::Conflict("That name is taken. Try another.".into()));
    }

    let login = s
        .verifier
        .github_login(&s.cfg.supabase_anon_key, &user.token)
        .await?
        .ok_or_else(|| AppError::BadRequest("Connect your GitHub account first.".into()))?;
    match s.github.check_access(&repo, &login).await? {
        RepoAccess::Ok => {}
        RepoAccess::NotInstalled => {
            return Err(AppError::BadRequest(format!(
                "Install the Cardinal GitHub App on {repo} first: {}",
                s.github.install_url()
            )))
        }
        RepoAccess::NoPermission => {
            return Err(AppError::BadRequest(format!("You need write access to {repo} to deploy it.")))
        }
    }

    let space = ensure_space(&s, &user).await?;
    let app_uuid = s
        .coolify
        .create_app(&NewApp {
            project_uuid: &space,
            name: &slug,
            git_repository: &repo,
            git_branch: &req.branch,
            build_pack: &req.build_pack,
            ports_exposes: req.port.to_string(),
            // Sozu terminates TLS at the edge; the apps server only sees plain HTTP.
            domains: format!("http://{slug}.{}", s.cfg.apps_domain),
            limits_memory: &s.cfg.app_memory_limit,
            limits_cpus: &s.cfg.app_cpu_limit,
        })
        .await?;
    let id = match db::insert_project(&s.pool, &user.id, &slug, &repo, &req.branch, &req.build_pack, req.port, &app_uuid)
        .await
    {
        Ok(id) => id,
        Err(e) => {
            // Don't leave an orphan behind if two people raced for the same name.
            let _ = s.coolify.delete_app(&app_uuid).await;
            return Err(if e.to_string().contains("Duplicate") {
                AppError::Conflict("That name is taken. Try another.".into())
            } else {
                e.into()
            });
        }
    };
    let p = owned(&s, &user, id).await?;
    Ok(Json(project_json(&s, &p)))
}

#[derive(Deserialize)]
struct ProjectPatch {
    branch: Option<String>,
    build_pack: Option<String>,
    port: Option<i32>,
}

async fn update_project(
    State(s): State<AppState>,
    user: User,
    Path(id): Path<i64>,
    Json(req): Json<ProjectPatch>,
) -> AppResult<Json<Value>> {
    let p = owned(&s, &user, id).await?;
    let branch = req.branch.unwrap_or(p.branch.clone());
    let build_pack = req.build_pack.unwrap_or(p.build_pack.clone());
    let port = req.port.unwrap_or(p.port);
    validate_settings(&branch, &build_pack, port)?;
    s.coolify
        .update_app(
            &p.coolify_app_uuid,
            json!({ "git_branch": branch, "build_pack": build_pack, "ports_exposes": port.to_string() }),
        )
        .await?;
    db::update_project(&s.pool, id, &branch, &build_pack, port).await?;
    let p = owned(&s, &user, id).await?;
    Ok(Json(project_json(&s, &p)))
}

async fn delete_project(State(s): State<AppState>, user: User, Path(id): Path<i64>) -> AppResult<Json<Value>> {
    let p = owned(&s, &user, id).await?;
    s.coolify.delete_app(&p.coolify_app_uuid).await?;
    db::delete_project(&s.pool, id).await?;
    Ok(Json(json!({ "deleted": true })))
}

async fn list_env(State(s): State<AppState>, user: User, Path(id): Path<i64>) -> AppResult<Json<Value>> {
    let p = owned(&s, &user, id).await?;
    let vars = s.coolify.envs(&p.coolify_app_uuid).await?;
    // Values are write-only from the panel.
    Ok(Json(json!(vars.iter().map(|v| json!({ "id": v.uuid, "key": v.key })).collect::<Vec<_>>())))
}

#[derive(Deserialize)]
struct EnvInput {
    vars: Vec<EnvPair>,
}
#[derive(Deserialize)]
struct EnvPair {
    key: String,
    value: String,
}

async fn set_env(
    State(s): State<AppState>,
    user: User,
    Path(id): Path<i64>,
    Json(req): Json<EnvInput>,
) -> AppResult<Json<Value>> {
    let p = owned(&s, &user, id).await?;
    if req.vars.len() > 100 {
        return Err(AppError::BadRequest("At most 100 variables at a time.".into()));
    }
    let mut pairs = vec![];
    for v in req.vars {
        if !ENV_KEY.is_match(&v.key) {
            return Err(AppError::BadRequest(format!("{} is not a valid variable name.", v.key)));
        }
        if v.value.len() > 32 * 1024 {
            return Err(AppError::BadRequest(format!("{} is too long.", v.key)));
        }
        pairs.push((v.key, v.value));
    }
    s.coolify.set_envs(&p.coolify_app_uuid, &pairs).await?;
    Ok(Json(json!({ "saved": pairs.len(), "note": "Redeploy to apply." })))
}

async fn delete_env(
    State(s): State<AppState>,
    user: User,
    Path((id, env)): Path<(i64, String)>,
) -> AppResult<Json<Value>> {
    let p = owned(&s, &user, id).await?;
    // Only delete a variable that belongs to this project's app.
    let vars = s.coolify.envs(&p.coolify_app_uuid).await?;
    if !vars.iter().any(|v| v.uuid == env) {
        return Err(AppError::NotFound);
    }
    s.coolify.delete_env(&p.coolify_app_uuid, &env).await?;
    Ok(Json(json!({ "deleted": true })))
}

async fn deploy_project(State(s): State<AppState>, user: User, Path(id): Path<i64>) -> AppResult<Json<Value>> {
    let p = owned(&s, &user, id).await?;
    let dep = deploy::start(&s.pool, &s.coolify, &s.hub, &p, "manual", None).await?;
    Ok(Json(json!({ "deployment_id": dep })))
}

async fn project_action(
    State(s): State<AppState>,
    user: User,
    Path((id, action)): Path<(i64, String)>,
) -> AppResult<Json<Value>> {
    if !matches!(action.as_str(), "start" | "stop" | "restart") {
        return Err(AppError::NotFound);
    }
    let p = owned(&s, &user, id).await?;
    s.coolify.app_action(&p.coolify_app_uuid, &action).await?;
    Ok(Json(json!({ "ok": true })))
}

async fn list_deployments(State(s): State<AppState>, user: User, Path(id): Path<i64>) -> AppResult<Json<Value>> {
    owned(&s, &user, id).await?;
    Ok(Json(json!(db::deployments(&s.pool, id).await?)))
}

async fn runtime_logs(State(s): State<AppState>, user: User, Path(id): Path<i64>) -> AppResult<Json<Value>> {
    let p = owned(&s, &user, id).await?;
    let raw = s.coolify.app_logs(&p.coolify_app_uuid, 300).await?;
    let secrets = s.coolify.envs(&p.coolify_app_uuid).await?.into_iter().filter_map(|e| e.value).collect();
    let scrubber = Scrubber::new(&p.coolify_app_uuid, "", &p.slug, secrets);
    let lines: Vec<LogLine> = logs::parse_raw(&raw).iter().filter_map(|l| scrubber.clean(l)).collect();
    Ok(Json(json!(lines)))
}

// ---- Live deployment stream -------------------------------------------------

/// Browsers cannot set headers on a WebSocket, so the first message carries the token:
/// `{"token": "<supabase access token>"}`.
async fn stream(State(s): State<AppState>, Path(id): Path<i64>, ws: WebSocketUpgrade) -> impl IntoResponse {
    ws.on_upgrade(move |socket| async move {
        if let Err(e) = run_stream(s, id, socket).await {
            tracing::debug!(error = ?e, "stream closed");
        }
    })
}

async fn send(socket: &mut WebSocket, ev: &Event) -> anyhow::Result<()> {
    socket.send(Message::Text(serde_json::to_string(ev)?.into())).await?;
    Ok(())
}

async fn run_stream(s: AppState, id: i64, mut socket: WebSocket) -> anyhow::Result<()> {
    let first = tokio::time::timeout(Duration::from_secs(10), socket.recv()).await?;
    let token = match first {
        Some(Ok(Message::Text(t))) => serde_json::from_str::<Value>(&t)?
            .get("token")
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .unwrap_or_default(),
        _ => return Ok(()),
    };
    let claims = s.verifier.verify(&token).await.map_err(|_| anyhow::anyhow!("bad token"))?;
    let Some(stored) = db::deployment_log(&s.pool, &claims.sub, id).await? else {
        socket.send(Message::Text(r#"{"type":"error","error":"not found"}"#.into())).await?;
        return Ok(());
    };

    if let Some(live) = s.hub.get(id) {
        let mut rx = {
            let l = live.read().await;
            send(
                &mut socket,
                &Event::Snapshot { status: l.status.clone(), steps: l.steps.clone(), lines: l.lines.clone() },
            )
            .await?;
            l.tx.subscribe()
        };
        loop {
            tokio::select! {
                ev = rx.recv() => match ev {
                    Ok(ev) => {
                        let done = matches!(&ev, Event::Status { status } if matches!(status.as_str(), "live" | "failed" | "cancelled"));
                        send(&mut socket, &ev).await?;
                        if done { break; }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        let l = live.read().await;
                        send(&mut socket, &Event::Snapshot { status: l.status.clone(), steps: l.steps.clone(), lines: l.lines.clone() }).await?;
                    }
                    Err(_) => break,
                },
                msg = socket.recv() => if !matches!(msg, Some(Ok(_))) { return Ok(()); },
            }
        }
    } else {
        let steps: Vec<Step> = stored
            .steps_json
            .as_deref()
            .and_then(|j| serde_json::from_str(j).ok())
            .unwrap_or_else(|| Flow::new().steps);
        let lines: Vec<LogLine> = stored.log.as_deref().and_then(|j| serde_json::from_str(j).ok()).unwrap_or_default();
        send(&mut socket, &Event::Snapshot { status: stored.status, steps, lines }).await?;
    }
    let _ = socket.send(Message::Close(None)).await;
    Ok(())
}

// ---- Databases ---------------------------------------------------------------

async fn list_databases(State(s): State<AppState>, user: User) -> AppResult<Json<Value>> {
    let dbs = db::user_databases(&s.pool, &user.id).await?;
    let out: Vec<Value> = dbs
        .iter()
        .map(|d| {
            let host = match d.kind.as_str() {
                "mysql" => format!("{}:3306", s.cfg.mysql_public_host),
                _ => format!("{}:6379", d.coolify_uuid.clone().unwrap_or_default()),
            };
            json!({ "kind": d.kind, "name": d.name, "host": host, "created_at": d.created_at })
        })
        .collect();
    Ok(Json(json!(out)))
}

#[derive(Deserialize)]
struct NewDatabase {
    kind: String,
}

async fn create_database(
    State(s): State<AppState>,
    user: User,
    Json(req): Json<NewDatabase>,
) -> AppResult<Json<Value>> {
    if db::user_database(&s.pool, &user.id, &req.kind).await?.is_some() {
        return Err(AppError::Conflict("You already have one. Rotate its password to get new credentials.".into()));
    }
    let name = provision::db_name(&user.id);
    match req.kind.as_str() {
        "mysql" => {
            let prov = s.mysql.as_ref().ok_or_else(|| AppError::BadRequest("MySQL is not enabled.".into()))?;
            let password = prov.create(&name).await?;
            db::insert_user_database(&s.pool, &user.id, "mysql", &name, None).await?;
            let url = format!("mysql://{name}:{password}@{}:3306/{name}", s.cfg.mysql_public_host);
            Ok(Json(json!({ "kind": "mysql", "url": url, "shown_once": true })))
        }
        "redis" => {
            let space = ensure_space(&s, &user).await?;
            let password = provision::secret(24);
            let uuid = s.coolify.create_redis(&space, &format!("{name}-redis"), &password, &s.cfg.redis_memory_limit).await?;
            db::insert_user_database(&s.pool, &user.id, "redis", &format!("{name}-redis"), Some(&uuid)).await?;
            // Containers in the user's space reach Redis by its container name.
            let url = format!("redis://default:{password}@{uuid}:6379/0");
            Ok(Json(json!({ "kind": "redis", "url": url, "shown_once": true })))
        }
        _ => Err(AppError::BadRequest("Database type must be mysql or redis.".into())),
    }
}

async fn rotate_database(State(s): State<AppState>, user: User, Path(kind): Path<String>) -> AppResult<Json<Value>> {
    if kind != "mysql" {
        return Err(AppError::BadRequest("Only MySQL passwords can be rotated here.".into()));
    }
    let d = db::user_database(&s.pool, &user.id, "mysql").await?.ok_or(AppError::NotFound)?;
    let prov = s.mysql.as_ref().ok_or_else(|| AppError::BadRequest("MySQL is not enabled.".into()))?;
    let password = prov.rotate(&d.name).await?;
    let url = format!("mysql://{0}:{password}@{1}:3306/{0}", d.name, s.cfg.mysql_public_host);
    Ok(Json(json!({ "kind": "mysql", "url": url, "shown_once": true })))
}

async fn delete_database(State(s): State<AppState>, user: User, Path(kind): Path<String>) -> AppResult<Json<Value>> {
    let d = db::user_database(&s.pool, &user.id, &kind).await?.ok_or(AppError::NotFound)?;
    match kind.as_str() {
        "mysql" => {
            if let Some(prov) = s.mysql.as_ref() {
                prov.remove(&d.name).await?;
            }
        }
        _ => {
            if let Some(uuid) = &d.coolify_uuid {
                s.coolify.delete_database(uuid).await?;
            }
        }
    }
    db::delete_user_database(&s.pool, d.id).await?;
    Ok(Json(json!({ "deleted": true })))
}

async fn usage(State(s): State<AppState>, user: User) -> AppResult<Json<Value>> {
    let mysql_bytes = match (db::user_database(&s.pool, &user.id, "mysql").await?, s.mysql.as_ref()) {
        (Some(d), Some(prov)) => prov.size(&d.name).await.unwrap_or(0),
        _ => 0,
    };
    // Volume usage comes from the apps server's XFS quota report (quota agent, next milestone).
    Ok(Json(json!({ "limit_bytes": STORAGE_LIMIT_BYTES, "mysql_bytes": mysql_bytes, "volume_bytes": null })))
}

// ---- GitHub webhook ------------------------------------------------------------

async fn github_webhook(State(s): State<AppState>, headers: HeaderMap, body: Bytes) -> AppResult<Json<Value>> {
    let sig = headers.get("x-hub-signature-256").and_then(|v| v.to_str().ok());
    if s.github.verify_signature(&body, sig).is_err() {
        return Err(AppError::Unauthorized);
    }
    let event = headers.get("x-github-event").and_then(|v| v.to_str().ok()).unwrap_or_default();
    if event != "push" {
        return Ok(Json(json!({ "ignored": event })));
    }
    let v: Value = serde_json::from_slice(&body).map_err(|_| AppError::BadRequest("bad payload".into()))?;
    let repo = v.pointer("/repository/full_name").and_then(|x| x.as_str()).unwrap_or_default();
    let branch = v.get("ref").and_then(|x| x.as_str()).and_then(|r| r.strip_prefix("refs/heads/")).unwrap_or_default();
    let commit = v.get("after").and_then(|x| x.as_str());
    if v.get("deleted").and_then(|x| x.as_bool()) == Some(true) || repo.is_empty() || branch.is_empty() {
        return Ok(Json(json!({ "ignored": "no branch" })));
    }
    let projects = db::projects_for_push(&s.pool, repo, branch).await?;
    let mut started = vec![];
    for p in projects {
        match deploy::start(&s.pool, &s.coolify, &s.hub, &p, "push", commit).await {
            Ok(id) => started.push(id),
            Err(e) => tracing::error!(error = ?e, project = p.id, "webhook deploy failed"),
        }
    }
    Ok(Json(json!({ "deployments": started })))
}
