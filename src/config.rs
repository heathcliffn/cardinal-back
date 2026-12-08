use anyhow::{Context, Result};

/// All settings come from environment variables (see deploy/cardinal.env.example).
#[derive(Clone, Debug)]
pub struct Config {
    pub bind: String,
    pub public_url: String,
    pub apps_domain: String,

    pub database_url: String,
    /// Admin connection used only to create per-user MySQL databases. Optional.
    pub mysql_admin_url: Option<String>,
    /// Host name users' apps use to reach MySQL (shown in connection strings).
    pub mysql_public_host: String,
    /// MySQL host pattern user accounts may connect from, e.g. `192.168.100.%`.
    pub mysql_user_host: String,

    pub supabase_url: String,
    pub supabase_anon_key: String,
    /// Legacy HS256 JWT secret. When unset, tokens are checked against the project's JWKS.
    pub supabase_jwt_secret: Option<String>,

    pub coolify_url: String,
    pub coolify_token: String,
    pub coolify_server_uuid: String,
    pub coolify_github_app_uuid: String,
    pub coolify_environment: String,

    pub github_app_id: String,
    pub github_app_slug: String,
    pub github_private_key_pem: Vec<u8>,
    pub github_webhook_secret: String,
    pub github_api_url: String,

    pub app_memory_limit: String,
    pub app_cpu_limit: String,
    pub redis_memory_limit: String,
    pub max_projects_per_user: i64,
}

fn req(name: &str) -> Result<String> {
    std::env::var(name).with_context(|| format!("missing environment variable {name}"))
}

fn opt(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

fn or(name: &str, default: &str) -> String {
    opt(name).unwrap_or_else(|| default.to_string())
}

impl Config {
    pub fn from_env() -> Result<Self> {
        let key_path = req("GITHUB_APP_PRIVATE_KEY_PATH")?;
        let github_private_key_pem = std::fs::read(&key_path)
            .with_context(|| format!("cannot read GitHub App private key at {key_path}"))?;
        Ok(Self {
            bind: or("CARDINAL_BIND", "127.0.0.1:8080"),
            public_url: req("CARDINAL_PUBLIC_URL")?.trim_end_matches('/').to_string(),
            apps_domain: req("CARDINAL_APPS_DOMAIN")?,
            database_url: req("DATABASE_URL")?,
            mysql_admin_url: opt("MYSQL_ADMIN_URL"),
            mysql_public_host: or("MYSQL_PUBLIC_HOST", "mysql.internal"),
            mysql_user_host: or("MYSQL_USER_HOST", "%"),
            supabase_url: req("SUPABASE_URL")?.trim_end_matches('/').to_string(),
            supabase_anon_key: req("SUPABASE_ANON_KEY")?,
            supabase_jwt_secret: opt("SUPABASE_JWT_SECRET"),
            coolify_url: req("COOLIFY_URL")?.trim_end_matches('/').to_string(),
            coolify_token: req("COOLIFY_TOKEN")?,
            coolify_server_uuid: req("COOLIFY_SERVER_UUID")?,
            coolify_github_app_uuid: req("COOLIFY_GITHUB_APP_UUID")?,
            coolify_environment: or("COOLIFY_ENVIRONMENT", "production"),
            github_app_id: req("GITHUB_APP_ID")?,
            github_app_slug: req("GITHUB_APP_SLUG")?,
            github_private_key_pem,
            github_webhook_secret: req("GITHUB_WEBHOOK_SECRET")?,
            github_api_url: or("GITHUB_API_URL", "https://api.github.com").trim_end_matches('/').to_string(),
            app_memory_limit: or("APP_MEMORY_LIMIT", "256m"),
            app_cpu_limit: or("APP_CPU_LIMIT", "0.5"),
            redis_memory_limit: or("REDIS_MEMORY_LIMIT", "48m"),
            max_projects_per_user: or("MAX_PROJECTS_PER_USER", "3").parse().unwrap_or(3),
        })
    }
}
