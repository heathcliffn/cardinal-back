//! Thin client for the Coolify v4 REST API (`/api/v1`). Nothing in here is ever
//! shown to users directly: errors are logged and replaced with generic messages.

use anyhow::{anyhow, bail, Context, Result};
use reqwest::{Method, StatusCode};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Clone)]
pub struct Coolify {
    base: String,
    token: String,
    http: reqwest::Client,
    pub server_uuid: String,
    pub github_app_uuid: String,
    pub environment: String,
}

#[derive(Debug, Deserialize)]
struct Uuid {
    uuid: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Deployment {
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub logs: Option<String>,
    #[serde(default)]
    pub commit: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct EnvVar {
    pub uuid: String,
    pub key: String,
    #[serde(default)]
    pub value: Option<String>,
    #[serde(default)]
    pub is_preview: bool,
}

#[derive(Debug, Serialize)]
pub struct NewApp<'a> {
    pub project_uuid: &'a str,
    pub name: &'a str,
    pub git_repository: &'a str,
    pub git_branch: &'a str,
    pub build_pack: &'a str,
    pub ports_exposes: String,
    pub domains: String,
    pub limits_memory: &'a str,
    pub limits_cpus: &'a str,
}

impl Coolify {
    pub fn new(
        base: String,
        token: String,
        server_uuid: String,
        github_app_uuid: String,
        environment: String,
        http: reqwest::Client,
    ) -> Self {
        Self { base: format!("{base}/api/v1"), token, http, server_uuid, github_app_uuid, environment }
    }

    async fn call<T: DeserializeOwned>(&self, method: Method, path: &str, body: Option<Value>) -> Result<T> {
        let resp = self.send(method, path, body).await?;
        let text = resp.text().await?;
        serde_json::from_str(&text).with_context(|| format!("unexpected Coolify response for {path}: {text}"))
    }

    async fn send(&self, method: Method, path: &str, body: Option<Value>) -> Result<reqwest::Response> {
        let mut req = self.http.request(method.clone(), format!("{}{}", self.base, path)).bearer_auth(&self.token);
        if let Some(b) = body {
            req = req.json(&b);
        }
        let resp = req.send().await.with_context(|| format!("Coolify {method} {path}"))?;
        let status = resp.status();
        if !status.is_success() {
            let text = resp.text().await.unwrap_or_default();
            bail!("Coolify {method} {path} returned {status}: {text}");
        }
        Ok(resp)
    }

    pub async fn create_project(&self, name: &str) -> Result<String> {
        let r: Uuid = self
            .call(Method::POST, "/projects", Some(json!({ "name": name, "description": "Cardinal user space" })))
            .await?;
        Ok(r.uuid)
    }

    /// Creates an application from a private repo through the shared GitHub App.
    /// Coolify's own auto-deploy is off: Cardinal receives the webhooks and triggers deploys.
    pub async fn create_app(&self, app: &NewApp<'_>) -> Result<String> {
        let mut body = serde_json::to_value(app)?;
        let extra = json!({
            "server_uuid": self.server_uuid,
            "environment_name": self.environment,
            "github_app_uuid": self.github_app_uuid,
            "is_auto_deploy_enabled": false,
            "instant_deploy": false,
        });
        merge(&mut body, extra);
        let r: Uuid = self.call(Method::POST, "/applications/private-github-app", Some(body)).await?;
        Ok(r.uuid)
    }

    pub async fn update_app(&self, uuid: &str, patch: Value) -> Result<()> {
        self.send(Method::PATCH, &format!("/applications/{uuid}"), Some(patch)).await?;
        Ok(())
    }

    pub async fn delete_app(&self, uuid: &str) -> Result<()> {
        self.send(Method::DELETE, &format!("/applications/{uuid}?delete_volumes=true&delete_configurations=true"), None)
            .await?;
        Ok(())
    }

    /// Queues a deployment and returns its id.
    pub async fn deploy(&self, uuid: &str, force: bool) -> Result<String> {
        let path = format!("/deploy?uuid={uuid}&force={force}");
        // Newer Coolify versions document POST; older v4 betas only accept GET.
        let resp = match self.send(Method::POST, &path, None).await {
            Ok(r) => r,
            Err(e) if e.to_string().contains(&StatusCode::METHOD_NOT_ALLOWED.as_u16().to_string()) => {
                self.send(Method::GET, &path, None).await?
            }
            Err(e) => return Err(e),
        };
        let v: Value = resp.json().await?;
        v.get("deployments")
            .and_then(|d| d.as_array())
            .and_then(|d| d.first())
            .and_then(|d| d.get("deployment_uuid"))
            .and_then(|d| d.as_str())
            .map(str::to_string)
            .ok_or_else(|| anyhow!("Coolify deploy response had no deployment id: {v}"))
    }

    pub async fn deployment(&self, deployment_uuid: &str) -> Result<Deployment> {
        self.call(Method::GET, &format!("/deployments/{deployment_uuid}"), None).await
    }

    pub async fn envs(&self, uuid: &str) -> Result<Vec<EnvVar>> {
        let all: Vec<EnvVar> = self.call(Method::GET, &format!("/applications/{uuid}/envs"), None).await?;
        Ok(all.into_iter().filter(|e| !e.is_preview).collect())
    }

    pub async fn set_envs(&self, uuid: &str, vars: &[(String, String)]) -> Result<()> {
        let data: Vec<Value> = vars.iter().map(|(k, v)| json!({ "key": k, "value": v, "is_preview": false })).collect();
        self.send(Method::PATCH, &format!("/applications/{uuid}/envs/bulk"), Some(json!({ "data": data }))).await?;
        Ok(())
    }

    pub async fn delete_env(&self, uuid: &str, env_uuid: &str) -> Result<()> {
        self.send(Method::DELETE, &format!("/applications/{uuid}/envs/{env_uuid}"), None).await?;
        Ok(())
    }

    pub async fn app_action(&self, uuid: &str, action: &str) -> Result<()> {
        self.send(Method::POST, &format!("/applications/{uuid}/{action}"), None).await?;
        Ok(())
    }

    /// Runtime logs of the running container.
    pub async fn app_logs(&self, uuid: &str, lines: u32) -> Result<String> {
        let v: Value = self.call(Method::GET, &format!("/applications/{uuid}/logs?lines={lines}"), None).await?;
        Ok(v.get("logs").and_then(|l| l.as_str()).unwrap_or_default().to_string())
    }

    pub async fn create_redis(&self, project_uuid: &str, name: &str, password: &str, memory: &str) -> Result<String> {
        let body = json!({
            "server_uuid": self.server_uuid,
            "project_uuid": project_uuid,
            "environment_name": self.environment,
            "name": name,
            "redis_password": password,
            "limits_memory": memory,
            "instant_deploy": true,
        });
        let r: Uuid = self.call(Method::POST, "/databases/redis", Some(body)).await?;
        Ok(r.uuid)
    }

    pub async fn delete_database(&self, uuid: &str) -> Result<()> {
        self.send(Method::DELETE, &format!("/databases/{uuid}?delete_volumes=true"), None).await?;
        Ok(())
    }
}

fn merge(target: &mut Value, extra: Value) {
    if let (Some(t), Value::Object(e)) = (target.as_object_mut(), extra) {
        for (k, v) in e {
            t.insert(k, v);
        }
    }
}
