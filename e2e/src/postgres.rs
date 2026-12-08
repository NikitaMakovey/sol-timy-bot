//! A fresh Postgres database per run on the shared `timy-pg-test` container.

use anyhow::{Context, Result};
use sqlx::{Connection, PgConnection, PgPool, postgres::PgPoolOptions};

/// Admin URL (any existing database on the server): `$E2E_PG_ADMIN_URL`.
pub fn admin_url() -> String {
    crate::env_or("E2E_PG_ADMIN_URL", "postgres://postgres:postgres@127.0.0.1:55432/postgres")
}

pub struct TestDb {
    admin_url: String,
    pub name: String,
    pub url: String,
}

impl TestDb {
    /// `CREATE DATABASE timy_e2e_<label>_<unix_ms>_<rand>`.
    pub async fn create(label: &str) -> Result<Self> {
        let admin_url = admin_url();
        let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_millis();
        let name = format!("timy_e2e_{label}_{ms}_{:04x}", rand::random::<u16>());
        let mut conn = PgConnection::connect(&admin_url)
            .await
            .with_context(|| format!("connect {admin_url} (start it: docker start timy-pg-test)"))?;
        // `name` is generated here from [a-z0-9_] only.
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(r#"CREATE DATABASE "{name}""#))).execute(&mut conn).await?;
        conn.close().await?;
        let mut url = reqwest::Url::parse(&admin_url)?;
        url.set_path(&name);
        Ok(Self { admin_url, name, url: url.to_string() })
    }

    pub async fn pool(&self) -> Result<PgPool> {
        Ok(PgPoolOptions::new().max_connections(2).connect(&self.url).await?)
    }

    /// `DROP DATABASE … WITH (FORCE)` (terminates leftover connections).
    pub async fn drop_db(self) -> Result<()> {
        let mut conn = PgConnection::connect(&self.admin_url).await?;
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(r#"DROP DATABASE IF EXISTS "{}" WITH (FORCE)"#, self.name)))
            .execute(&mut conn)
            .await?;
        conn.close().await?;
        Ok(())
    }
}
