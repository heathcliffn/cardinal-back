use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::{FromRow, MySqlPool};

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct Project {
    pub id: i64,
    pub user_id: String,
    pub slug: String,
    pub repo: String,
    pub branch: String,
    pub build_pack: String,
    pub port: i32,
    #[serde(skip)]
    pub coolify_app_uuid: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct DeploymentRow {
    pub id: i64,
    pub project_id: i64,
    pub status: String,
    pub commit_sha: Option<String>,
    pub trigger_kind: String,
    pub created_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, FromRow)]
pub struct DeploymentLog {
    pub status: String,
    pub steps_json: Option<String>,
    pub log: Option<String>,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct UserDatabase {
    pub id: i64,
    pub kind: String,
    pub name: String,
    #[serde(skip)]
    pub coolify_uuid: Option<String>,
    pub created_at: DateTime<Utc>,
}

const PROJECT_COLS: &str = "id, user_id, slug, repo, branch, build_pack, port, coolify_app_uuid, created_at";

pub async fn space_for(pool: &MySqlPool, user_id: &str) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar("SELECT coolify_project_uuid FROM user_spaces WHERE user_id = ?")
        .bind(user_id)
        .fetch_optional(pool)
        .await
}

pub async fn insert_space(pool: &MySqlPool, user_id: &str, uuid: &str) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO user_spaces (user_id, coolify_project_uuid) VALUES (?, ?)")
        .bind(user_id)
        .bind(uuid)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn projects_for(pool: &MySqlPool, user_id: &str) -> sqlx::Result<Vec<Project>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT {PROJECT_COLS} FROM projects WHERE user_id = ? ORDER BY id")))
        .bind(user_id)
        .fetch_all(pool)
        .await
}

pub async fn count_projects(pool: &MySqlPool, user_id: &str) -> sqlx::Result<i64> {
    sqlx::query_scalar("SELECT COUNT(*) FROM projects WHERE user_id = ?").bind(user_id).fetch_one(pool).await
}

pub async fn slug_taken(pool: &MySqlPool, slug: &str) -> sqlx::Result<bool> {
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM projects WHERE slug = ?").bind(slug).fetch_one(pool).await?;
    Ok(n > 0)
}

/// A project, only if it belongs to `user_id`.
pub async fn project(pool: &MySqlPool, user_id: &str, id: i64) -> sqlx::Result<Option<Project>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT {PROJECT_COLS} FROM projects WHERE id = ? AND user_id = ?")))
        .bind(id)
        .bind(user_id)
        .fetch_optional(pool)
        .await
}

pub async fn projects_for_push(pool: &MySqlPool, repo: &str, branch: &str) -> sqlx::Result<Vec<Project>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT {PROJECT_COLS} FROM projects WHERE repo = ? AND branch = ?")))
        .bind(repo)
        .bind(branch)
        .fetch_all(pool)
        .await
}

#[allow(clippy::too_many_arguments)]
pub async fn insert_project(
    pool: &MySqlPool,
    user_id: &str,
    slug: &str,
    repo: &str,
    branch: &str,
    build_pack: &str,
    port: i32,
    app_uuid: &str,
) -> sqlx::Result<i64> {
    let r = sqlx::query(
        "INSERT INTO projects (user_id, slug, repo, branch, build_pack, port, coolify_app_uuid) VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(user_id)
    .bind(slug)
    .bind(repo)
    .bind(branch)
    .bind(build_pack)
    .bind(port)
    .bind(app_uuid)
    .execute(pool)
    .await?;
    Ok(r.last_insert_id() as i64)
}

pub async fn update_project(pool: &MySqlPool, id: i64, branch: &str, build_pack: &str, port: i32) -> sqlx::Result<()> {
    sqlx::query("UPDATE projects SET branch = ?, build_pack = ?, port = ? WHERE id = ?")
        .bind(branch)
        .bind(build_pack)
        .bind(port)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn delete_project(pool: &MySqlPool, id: i64) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM projects WHERE id = ?").bind(id).execute(pool).await?;
    Ok(())
}

pub async fn insert_deployment(
    pool: &MySqlPool,
    project_id: i64,
    uuid: &str,
    trigger: &str,
    commit: Option<&str>,
) -> sqlx::Result<i64> {
    let r = sqlx::query(
        "INSERT INTO deployments (project_id, coolify_deployment_uuid, status, trigger_kind, commit_sha) VALUES (?, ?, 'queued', ?, ?)",
    )
    .bind(project_id)
    .bind(uuid)
    .bind(trigger)
    .bind(commit)
    .execute(pool)
    .await?;
    Ok(r.last_insert_id() as i64)
}

pub async fn set_deployment_status(pool: &MySqlPool, id: i64, status: &str) -> sqlx::Result<()> {
    sqlx::query("UPDATE deployments SET status = ? WHERE id = ?").bind(status).bind(id).execute(pool).await?;
    Ok(())
}

pub async fn finish_deployment(pool: &MySqlPool, id: i64, status: &str, steps: &str, log: &str) -> sqlx::Result<()> {
    sqlx::query("UPDATE deployments SET status = ?, steps_json = ?, log = ?, finished_at = CURRENT_TIMESTAMP WHERE id = ?")
        .bind(status)
        .bind(steps)
        .bind(log)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn deployments(pool: &MySqlPool, project_id: i64) -> sqlx::Result<Vec<DeploymentRow>> {
    sqlx::query_as(
        "SELECT id, project_id, status, commit_sha, trigger_kind, created_at, finished_at FROM deployments \
         WHERE project_id = ? ORDER BY id DESC LIMIT 30",
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
}

/// A deployment, only if its project belongs to `user_id`.
pub async fn deployment_log(pool: &MySqlPool, user_id: &str, id: i64) -> sqlx::Result<Option<DeploymentLog>> {
    sqlx::query_as(
        "SELECT d.status, d.steps_json, d.log FROM deployments d JOIN projects p ON p.id = d.project_id \
         WHERE d.id = ? AND p.user_id = ?",
    )
    .bind(id)
    .bind(user_id)
    .fetch_optional(pool)
    .await
}

pub async fn user_databases(pool: &MySqlPool, user_id: &str) -> sqlx::Result<Vec<UserDatabase>> {
    sqlx::query_as("SELECT id, kind, name, coolify_uuid, created_at FROM user_databases WHERE user_id = ? ORDER BY id")
        .bind(user_id)
        .fetch_all(pool)
        .await
}

pub async fn user_database(pool: &MySqlPool, user_id: &str, kind: &str) -> sqlx::Result<Option<UserDatabase>> {
    sqlx::query_as("SELECT id, kind, name, coolify_uuid, created_at FROM user_databases WHERE user_id = ? AND kind = ?")
        .bind(user_id)
        .bind(kind)
        .fetch_optional(pool)
        .await
}

pub async fn insert_user_database(
    pool: &MySqlPool,
    user_id: &str,
    kind: &str,
    name: &str,
    coolify_uuid: Option<&str>,
) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO user_databases (user_id, kind, name, coolify_uuid) VALUES (?, ?, ?, ?)")
        .bind(user_id)
        .bind(kind)
        .bind(name)
        .bind(coolify_uuid)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn delete_user_database(pool: &MySqlPool, id: i64) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM user_databases WHERE id = ?").bind(id).execute(pool).await?;
    Ok(())
}
