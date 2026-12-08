//! Per-user databases: a MySQL schema on the shared MySQL server, and a small
//! Redis container in the user's own space.

use anyhow::{bail, Result};
use sqlx::MySqlPool;

/// Random alphanumeric secret.
pub fn secret(len: usize) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789";
    let mut out = String::with_capacity(len);
    let mut buf = [0u8; 64];
    while out.len() < len {
        getrandom::fill(&mut buf).expect("system random source");
        for b in buf {
            // Rejection sampling keeps the distribution even.
            let limit = 256 - (256 % ALPHABET.len());
            if (b as usize) < limit && out.len() < len {
                out.push(ALPHABET[b as usize % ALPHABET.len()] as char);
            }
        }
    }
    out
}

/// `u_` + the first 12 hex digits of the Supabase user id.
pub fn db_name(user_id: &str) -> String {
    let hex: String = user_id.chars().filter(|c| c.is_ascii_hexdigit()).take(12).collect();
    format!("u_{}", hex.to_ascii_lowercase())
}

fn safe_ident(s: &str) -> bool {
    !s.is_empty() && s.len() <= 32 && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

fn safe_host(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '%' | '_' | '-' | ':'))
}

pub struct MySqlProvisioner {
    admin: MySqlPool,
    user_host: String,
}

impl MySqlProvisioner {
    pub fn new(admin: MySqlPool, user_host: String) -> Result<Self> {
        if !safe_host(&user_host) {
            bail!("MYSQL_USER_HOST has unexpected characters");
        }
        Ok(Self { admin, user_host })
    }

    /// Creates database and user `name` with access to that database only.
    /// Returns the password, which is never stored.
    pub async fn create(&self, name: &str) -> Result<String> {
        if !safe_ident(name) {
            bail!("unsafe database name");
        }
        let password = secret(24);
        let host = &self.user_host;
        let stmts = [
            format!("CREATE DATABASE IF NOT EXISTS `{name}` CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci"),
            format!("CREATE USER IF NOT EXISTS '{name}'@'{host}' IDENTIFIED BY '{password}' WITH MAX_USER_CONNECTIONS 10"),
            // `_` is a wildcard in GRANT: escape it so the grant covers exactly this database.
            format!("GRANT ALL PRIVILEGES ON `{}`.* TO '{name}'@'{host}'", name.replace('_', "\\_")),
        ];
        for s in stmts {
            sqlx::raw_sql(sqlx::AssertSqlSafe(s)).execute(&self.admin).await?;
        }
        Ok(password)
    }

    pub async fn rotate(&self, name: &str) -> Result<String> {
        if !safe_ident(name) {
            bail!("unsafe database name");
        }
        let password = secret(24);
        let s = format!("ALTER USER '{name}'@'{}' IDENTIFIED BY '{password}'", self.user_host);
        sqlx::raw_sql(sqlx::AssertSqlSafe(s)).execute(&self.admin).await?;
        Ok(password)
    }

    pub async fn remove(&self, name: &str) -> Result<()> {
        if !safe_ident(name) {
            bail!("unsafe database name");
        }
        for s in [format!("DROP USER IF EXISTS '{name}'@'{}'", self.user_host), format!("DROP DATABASE IF EXISTS `{name}`")] {
            sqlx::raw_sql(sqlx::AssertSqlSafe(s)).execute(&self.admin).await?;
        }
        Ok(())
    }

    /// Bytes used by the schema (data + indexes), for the 2 GB storage meter.
    pub async fn size(&self, name: &str) -> Result<u64> {
        let n: u64 = sqlx::query_scalar(
            "SELECT CAST(COALESCE(SUM(data_length + index_length), 0) AS UNSIGNED) \
             FROM information_schema.tables WHERE table_schema = ?",
        )
        .bind(name)
        .fetch_one(&self.admin)
        .await?;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_secrets() {
        assert_eq!(db_name("3F2504E0-4F89-11D3-9A0C-0305E82C3301"), "u_3f2504e04f89");
        assert!(safe_ident(&db_name("3f2504e0-4f89-11d3")));
        assert!(!safe_ident("x`; DROP"));
        assert!(safe_host("192.168.100.%"));
        assert!(!safe_host("x' OR 1"));
        let s = secret(24);
        assert_eq!(s.len(), 24);
        assert!(s.chars().all(|c| c.is_ascii_alphanumeric()));
        assert_ne!(secret(24), s);
    }
}
