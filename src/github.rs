//! Cardinal's own GitHub App: users install "Cardinal" on their repos, push
//! webhooks come to Cardinal, and Coolify is given the same App to clone with.

use anyhow::{anyhow, Context, Result};
use hmac::{Hmac, KeyInit, Mac};
use jsonwebtoken::{encode, Algorithm, EncodingKey, Header};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

#[derive(Clone)]
pub struct GitHub {
    app_id: String,
    pub slug: String,
    key: EncodingKey,
    webhook_secret: String,
    http: reqwest::Client,
    api: String,
}

#[derive(Serialize)]
struct AppClaims {
    iat: i64,
    exp: i64,
    iss: String,
}

#[derive(Debug, PartialEq)]
pub enum RepoAccess {
    Ok,
    /// The App is not installed on this repo.
    NotInstalled,
    /// The user cannot push to this repo.
    NoPermission,
}

impl GitHub {
    pub fn new(
        app_id: String,
        slug: String,
        pem: &[u8],
        webhook_secret: String,
        api: String,
        http: reqwest::Client,
    ) -> Result<Self> {
        let key = EncodingKey::from_rsa_pem(pem).context("GitHub App private key is not a valid RSA PEM")?;
        Ok(Self { app_id, slug, key, webhook_secret, http, api })
    }

    pub fn install_url(&self) -> String {
        format!("https://github.com/apps/{}/installations/new", self.slug)
    }

    fn app_jwt(&self) -> Result<String> {
        let now = chrono::Utc::now().timestamp();
        let claims = AppClaims { iat: now - 60, exp: now + 9 * 60, iss: self.app_id.clone() };
        Ok(encode(&Header::new(Algorithm::RS256), &claims, &self.key)?)
    }

    fn get(&self, url: String, token: &str, bearer_kind: &str) -> reqwest::RequestBuilder {
        self.http
            .get(url)
            .header("Accept", "application/vnd.github+json")
            .header("User-Agent", "cardinal")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .header("Authorization", format!("{bearer_kind} {token}"))
    }

    /// Checks that the App is installed on `repo` and that `login` can push to it.
    pub async fn check_access(&self, repo: &str, login: &str) -> Result<RepoAccess> {
        let jwt = self.app_jwt()?;
        let resp = self.get(format!("{}/repos/{repo}/installation", self.api), &jwt, "Bearer").send().await?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(RepoAccess::NotInstalled);
        }
        #[derive(Deserialize)]
        struct Inst {
            id: u64,
        }
        let inst: Inst = resp.error_for_status()?.json().await?;

        #[derive(Deserialize)]
        struct Tok {
            token: String,
        }
        let tok: Tok = self
            .http
            .post(format!("{}/app/installations/{}/access_tokens", self.api, inst.id))
            .header("Accept", "application/vnd.github+json")
            .header("User-Agent", "cardinal")
            .bearer_auth(&jwt)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;

        let resp = self
            .get(format!("{}/repos/{repo}/collaborators/{login}/permission", self.api), &tok.token, "token")
            .send()
            .await?;
        if !resp.status().is_success() {
            return Ok(RepoAccess::NoPermission);
        }
        let v: serde_json::Value = resp.json().await?;
        let perm = v.get("permission").and_then(|p| p.as_str()).unwrap_or("none");
        Ok(if matches!(perm, "admin" | "maintain" | "write") { RepoAccess::Ok } else { RepoAccess::NoPermission })
    }

    /// Verifies `X-Hub-Signature-256` over the raw request body.
    pub fn verify_signature(&self, body: &[u8], header: Option<&str>) -> Result<()> {
        let sig = header.and_then(|h| h.strip_prefix("sha256=")).ok_or_else(|| anyhow!("missing signature"))?;
        let sig = hex::decode(sig).context("bad signature hex")?;
        let mut mac = Hmac::<Sha256>::new_from_slice(self.webhook_secret.as_bytes())?;
        mac.update(body);
        mac.verify_slice(&sig).map_err(|_| anyhow!("signature mismatch"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn webhook_signature_roundtrip() {
        // A throwaway 2048-bit key is not needed for signature checks, so build the struct by hand.
        let gh = GitHub {
            app_id: "1".into(),
            slug: "cardinal".into(),
            key: EncodingKey::from_secret(b"unused").unwrap(),
            webhook_secret: "s3cret".into(),
            http: reqwest::Client::new(),
            api: String::new(),
        };
        let body = br#"{"ref":"refs/heads/main"}"#;
        let mut mac = Hmac::<Sha256>::new_from_slice(b"s3cret").unwrap();
        mac.update(body);
        let good = format!("sha256={}", hex::encode(mac.finalize().into_bytes()));
        assert!(gh.verify_signature(body, Some(&good)).is_ok());
        assert!(gh.verify_signature(body, Some("sha256=00")).is_err());
        assert!(gh.verify_signature(body, None).is_err());
    }
}
