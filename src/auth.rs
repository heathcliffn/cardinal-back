//! Supabase sign-in. The browser signs in with Supabase (GitHub or Google) and
//! sends its access token as `Authorization: Bearer <token>`. We verify it here.

use std::time::{Duration, Instant};

use axum::{extract::FromRequestParts, http::request::Parts};
use jsonwebtoken::{decode, decode_header, jwk::JwkSet, Algorithm, DecodingKey, Validation};
use serde::Deserialize;
use tokio::sync::RwLock;

use crate::{error::AppError, AppState};

#[derive(Debug, Clone, Deserialize)]
pub struct Claims {
    pub sub: String,
    #[serde(default)]
    pub email: Option<String>,
}

/// The signed-in user. Use it as a handler argument to require sign-in.
#[derive(Debug, Clone)]
pub struct User {
    pub id: String,
    pub email: Option<String>,
    /// Raw access token, used to read the user's linked identities from Supabase.
    pub token: String,
}

pub struct Verifier {
    supabase_url: String,
    secret: Option<String>,
    jwks: RwLock<Option<(JwkSet, Instant)>>,
    http: reqwest::Client,
}

impl Verifier {
    pub fn new(supabase_url: String, secret: Option<String>, http: reqwest::Client) -> Self {
        Self { supabase_url, secret, jwks: RwLock::new(None), http }
    }

    fn validation(&self, alg: Algorithm) -> Validation {
        let mut v = Validation::new(alg);
        v.set_audience(&["authenticated"]);
        v.set_issuer(&[format!("{}/auth/v1", self.supabase_url)]);
        v
    }

    async fn jwks(&self, force: bool) -> anyhow::Result<JwkSet> {
        {
            let cached = self.jwks.read().await;
            if let Some((set, at)) = cached.as_ref() {
                // Refetch on an unknown key id at most once a minute.
                if !force || at.elapsed() < Duration::from_secs(60) {
                    return Ok(set.clone());
                }
            }
        }
        let url = format!("{}/auth/v1/.well-known/jwks.json", self.supabase_url);
        let set: JwkSet = self.http.get(url).send().await?.error_for_status()?.json().await?;
        *self.jwks.write().await = Some((set.clone(), Instant::now()));
        Ok(set)
    }

    pub async fn verify(&self, token: &str) -> Result<Claims, AppError> {
        let header = decode_header(token).map_err(|_| AppError::Unauthorized)?;
        if let (Some(secret), Algorithm::HS256) = (&self.secret, header.alg) {
            let key = DecodingKey::from_secret(secret.as_bytes()).map_err(|_| AppError::Unauthorized)?;
            return decode::<Claims>(token, &key, &self.validation(Algorithm::HS256))
                .map(|d| d.claims)
                .map_err(|_| AppError::Unauthorized);
        }
        if !matches!(header.alg, Algorithm::ES256 | Algorithm::RS256) {
            return Err(AppError::Unauthorized);
        }
        let kid = header.kid.ok_or(AppError::Unauthorized)?;
        let mut set = self.jwks(false).await.map_err(AppError::Internal)?;
        if set.find(&kid).is_none() {
            set = self.jwks(true).await.map_err(AppError::Internal)?;
        }
        let jwk = set.find(&kid).ok_or(AppError::Unauthorized)?;
        let key = DecodingKey::from_jwk(jwk).map_err(|_| AppError::Unauthorized)?;
        decode::<Claims>(token, &key, &self.validation(header.alg))
            .map(|d| d.claims)
            .map_err(|_| AppError::Unauthorized)
    }

    /// The user's GitHub login, if they signed in with or linked GitHub.
    pub async fn github_login(&self, anon_key: &str, token: &str) -> anyhow::Result<Option<String>> {
        let url = format!("{}/auth/v1/user", self.supabase_url);
        let user: serde_json::Value = self
            .http
            .get(url)
            .header("apikey", anon_key)
            .bearer_auth(token)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let identities = user.get("identities").and_then(|v| v.as_array()).cloned().unwrap_or_default();
        for id in identities {
            if id.get("provider").and_then(|p| p.as_str()) == Some("github") {
                let data = id.get("identity_data");
                let login = data
                    .and_then(|d| d.get("user_name").or_else(|| d.get("preferred_username")))
                    .and_then(|v| v.as_str());
                if let Some(login) = login {
                    return Ok(Some(login.to_string()));
                }
            }
        }
        Ok(None)
    }
}

pub fn bearer(parts: &Parts) -> Option<String> {
    let value = parts.headers.get(axum::http::header::AUTHORIZATION)?.to_str().ok()?;
    value.strip_prefix("Bearer ").map(|t| t.trim().to_string())
}

impl FromRequestParts<AppState> for User {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        let token = bearer(parts).ok_or(AppError::Unauthorized)?;
        let claims = state.verifier.verify(&token).await?;
        Ok(User { id: claims.sub, email: claims.email, token })
    }
}
