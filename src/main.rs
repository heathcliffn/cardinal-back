//! Cardinal back end: the JSON API, live deploy streams and GitHub webhooks.
//! The panel lives in cardinal-front; Sozu routes /api and /webhooks here.

mod api;
mod auth;
mod config;
mod coolify;
mod db;
mod deploy;
mod error;
mod github;
mod logs;
mod provision;

use std::{sync::Arc, time::Duration};

use anyhow::Context;
use sqlx::mysql::MySqlPoolOptions;
use tracing_subscriber::EnvFilter;

#[derive(Clone)]
pub struct AppState {
    pub cfg: Arc<config::Config>,
    pub pool: sqlx::MySqlPool,
    pub verifier: Arc<auth::Verifier>,
    pub coolify: coolify::Coolify,
    pub github: github::GitHub,
    pub hub: deploy::Hub,
    pub mysql: Option<Arc<provision::MySqlProvisioner>>,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")))
        .init();

    let cfg = config::Config::from_env()?;
    let http = reqwest::Client::builder().timeout(Duration::from_secs(30)).user_agent("cardinal").build()?;

    let pool = MySqlPoolOptions::new()
        .max_connections(8)
        .connect(&cfg.database_url)
        .await
        .context("cannot connect to the Cardinal database")?;
    sqlx::migrate!("./migrations").run(&pool).await.context("database migration failed")?;

    let mysql = match &cfg.mysql_admin_url {
        Some(url) => {
            let admin = MySqlPoolOptions::new().max_connections(2).connect_lazy(url)?;
            Some(Arc::new(provision::MySqlProvisioner::new(admin, cfg.mysql_user_host.clone())?))
        }
        None => None,
    };

    let state = AppState {
        verifier: Arc::new(auth::Verifier::new(cfg.supabase_url.clone(), cfg.supabase_jwt_secret.clone(), http.clone())),
        coolify: coolify::Coolify::new(
            cfg.coolify_url.clone(),
            cfg.coolify_token.clone(),
            cfg.coolify_server_uuid.clone(),
            cfg.coolify_github_app_uuid.clone(),
            cfg.coolify_environment.clone(),
            http.clone(),
        ),
        github: github::GitHub::new(
            cfg.github_app_id.clone(),
            cfg.github_app_slug.clone(),
            &cfg.github_private_key_pem,
            cfg.github_webhook_secret.clone(),
            cfg.github_api_url.clone(),
            http.clone(),
        )?,
        hub: deploy::Hub::default(),
        mysql,
        pool,
        cfg: Arc::new(cfg),
    };

    let app = api::router()
        .layer(axum::extract::DefaultBodyLimit::max(2 * 1024 * 1024))
        .with_state(state.clone());

    let listener = tokio::net::TcpListener::bind(&state.cfg.bind).await?;
    tracing::info!("cardinal-back listening on {}", state.cfg.bind);
    axum::serve(listener, app).with_graceful_shutdown(shutdown()).await?;
    Ok(())
}

async fn shutdown() {
    let term = async {
        if let Ok(mut s) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            s.recv().await;
        }
    };
    tokio::select! { _ = tokio::signal::ctrl_c() => {}, _ = term => {} }
}
