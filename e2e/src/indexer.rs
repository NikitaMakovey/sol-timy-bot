//! The real `timy-indexer` binary as a subprocess + a typed client for its HTTP API.

use std::{
    fs::OpenOptions,
    net::SocketAddr,
    path::PathBuf,
    process::Stdio,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use tokio::process::{Child, Command};

#[derive(Debug, Clone)]
pub struct IndexerConfig {
    pub bin: PathBuf,
    pub rpc_url: String,
    /// `None` = periodic polling only.
    pub ws_url: Option<String>,
    pub database_url: String,
    pub webhook_url: String,
    pub webhook_secret: String,
    pub api_token: String,
    pub listen: SocketAddr,
    pub poll_interval_ms: u64,
    pub log_path: PathBuf,
}

/// `$INDEXER_BIN`, else `indexer/target/release/timy-indexer`.
pub fn default_bin() -> PathBuf {
    std::env::var_os("INDEXER_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::repo_root().join("indexer/target/release/timy-indexer"))
}

pub struct IndexerProc {
    child: Option<Child>,
    pub cfg: IndexerConfig,
    pub api: IndexerApi,
    /// Number of times the process was (re)started.
    pub starts: u32,
}

impl IndexerProc {
    pub async fn start(cfg: IndexerConfig) -> Result<Self> {
        ensure!(
            cfg.bin.is_file(),
            "indexer binary {} not found (cd indexer && cargo build --release)",
            cfg.bin.display()
        );
        let api = IndexerApi::new(format!("http://{}", cfg.listen), cfg.api_token.clone());
        let mut p = Self { child: None, cfg, api, starts: 0 };
        p.spawn().await?;
        Ok(p)
    }

    async fn spawn(&mut self) -> Result<()> {
        let c = &self.cfg;
        let log = OpenOptions::new().create(true).append(true).open(&c.log_path)?;
        let workdir = c.log_path.parent().map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let mut cmd = Command::new(&c.bin);
        // Run in the scratch dir so the binary's optional `.env` lookup never
        // picks up a developer's indexer/.env.
        cmd.current_dir(&workdir)
            .env("RPC_URL", &c.rpc_url)
            .env("WS_URL", c.ws_url.clone().unwrap_or_default())
            .env("DATABASE_URL", &c.database_url)
            .env("ESCROW_PROGRAM_ID", timy_escrow_client::PROGRAM_ID.to_string())
            .env("SERVER_WEBHOOK_URL", &c.webhook_url)
            .env("INDEXER_WEBHOOK_SECRET", &c.webhook_secret)
            .env("INDEXER_API_TOKEN", &c.api_token)
            .env("LISTEN_ADDR", c.listen.to_string())
            .env("POLL_INTERVAL_MS", c.poll_interval_ms.to_string())
            .env("COMMITMENT", "confirmed")
            .env("LOG_FORMAT", "json")
            .env("RUST_LOG", crate::env_or("E2E_INDEXER_LOG", "info,timy_indexer=debug"))
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log)
            .kill_on_drop(true);
        let child = cmd.spawn().with_context(|| format!("spawn {}", c.bin.display()))?;
        self.child = Some(child);
        self.starts += 1;
        self.wait_healthy(Duration::from_secs(60)).await
    }

    async fn wait_healthy(&mut self, timeout: Duration) -> Result<()> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(child) = self.child.as_mut()
                && let Some(status) = child.try_wait()?
            {
                bail!("timy-indexer exited during startup ({status}); see {}", self.cfg.log_path.display());
            }
            if let Ok(h) = self.api.health().await
                && h["ok"] == true
            {
                return Ok(());
            }
            if Instant::now() > deadline {
                bail!("timy-indexer not healthy after {timeout:?}; see {}", self.cfg.log_path.display());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    pub fn pid(&self) -> Option<u32> {
        self.child.as_ref().and_then(Child::id)
    }

    /// `kill -9`: no shutdown hooks run, in-flight work is lost mid-way.
    pub async fn kill9(&mut self) -> Result<()> {
        if let Some(mut c) = self.child.take() {
            c.kill().await.context("SIGKILL indexer")?; // tokio: SIGKILL + wait
        }
        Ok(())
    }

    /// SIGTERM and wait for a graceful exit (indexer grace period is 30 s).
    pub async fn terminate(&mut self) -> Result<std::process::ExitStatus> {
        let mut c = self.child.take().context("indexer not running")?;
        let pid = c.id().context("indexer already reaped")? as libc::pid_t;
        // SAFETY: plain kill(2) on our own child's pid.
        let rc = unsafe { libc::kill(pid, libc::SIGTERM) };
        ensure!(rc == 0, "kill(SIGTERM) failed: {}", std::io::Error::last_os_error());
        match tokio::time::timeout(Duration::from_secs(40), c.wait()).await {
            Ok(status) => Ok(status?),
            Err(_) => {
                c.kill().await?;
                bail!("indexer did not exit within 40 s of SIGTERM")
            }
        }
    }

    /// Start again with the same configuration (same database ⇒ resumes from cursors).
    pub async fn restart(&mut self) -> Result<()> {
        ensure!(self.child.is_none(), "indexer still running");
        self.spawn().await
    }
}

#[derive(Clone)]
pub struct IndexerApi {
    pub base: String,
    token: String,
    http: reqwest::Client,
}

impl IndexerApi {
    pub fn new(base: String, token: String) -> Self {
        let http = reqwest::Client::builder().timeout(Duration::from_secs(10)).build().expect("reqwest client");
        Self { base, token, http }
    }

    async fn get_json(&self, path: &str) -> Result<(u16, Value)> {
        let r = self.http.get(format!("{}{path}", self.base)).send().await?;
        let status = r.status().as_u16();
        let v = r.json::<Value>().await.unwrap_or(Value::Null);
        Ok((status, v))
    }

    pub async fn health(&self) -> Result<Value> {
        Ok(self.get_json("/health").await?.1)
    }

    pub async fn metrics(&self) -> Result<String> {
        Ok(self.http.get(format!("{}/metrics", self.base)).send().await?.error_for_status()?.text().await?)
    }

    /// `POST /v1/watch` (bearer).
    pub async fn watch(&self, addresses: &[String], collections: &[String]) -> Result<Value> {
        let r = self
            .http
            .post(format!("{}/v1/watch", self.base))
            .bearer_auth(&self.token)
            .json(&json!({ "addresses": addresses, "collections": collections }))
            .send()
            .await?;
        let status = r.status();
        let v: Value = r.json().await?;
        ensure!(status.is_success(), "POST /v1/watch → {status}: {v}");
        Ok(v)
    }

    /// `GET /v1/assets/:id`; `None` on 404.
    pub async fn asset(&self, id: &str) -> Result<Option<Value>> {
        match self.get_json(&format!("/v1/assets/{id}")).await? {
            (200, v) => Ok(Some(v)),
            (404, _) => Ok(None),
            (s, v) => bail!("GET /v1/assets/{id} → {s}: {v}"),
        }
    }

    pub async fn owner_assets(&self, wallet: &str, collection: Option<&str>) -> Result<Vec<Value>> {
        let q = collection.map(|c| format!("?collection={c}")).unwrap_or_default();
        self.items(&format!("/v1/owners/{wallet}/assets{q}")).await
    }

    pub async fn collection_assets(&self, collection: &str, owner: Option<&str>) -> Result<Vec<Value>> {
        let q = owner.map(|o| format!("?owner={o}")).unwrap_or_default();
        self.items(&format!("/v1/collections/{collection}/assets{q}")).await
    }

    pub async fn order_events(&self, order_id: &str) -> Result<Vec<Value>> {
        self.items(&format!("/v1/orders/{order_id}/events")).await
    }

    async fn items(&self, path: &str) -> Result<Vec<Value>> {
        let (s, v) = self.get_json(path).await?;
        ensure!(s == 200, "GET {path} → {s}: {v}");
        v["items"].as_array().cloned().with_context(|| format!("GET {path}: no items[] in {v}"))
    }

    /// Polls `f` until it returns `Some`.
    pub async fn wait_for<T, F, Fut>(&self, what: &str, timeout: Duration, mut f: F) -> Result<T>
    where
        F: FnMut(IndexerApi) -> Fut,
        Fut: std::future::Future<Output = Result<Option<T>>>,
    {
        let deadline = Instant::now() + timeout;
        let mut last_err = None;
        loop {
            match f(self.clone()).await {
                Ok(Some(v)) => return Ok(v),
                Ok(None) => {}
                Err(e) => last_err = Some(e),
            }
            if Instant::now() > deadline {
                bail!("timed out after {timeout:?} waiting for {what} (last error: {last_err:?})");
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

/// Parses `<name>_sum` and `<name>_count` of a Prometheus histogram.
pub fn histogram_sum_count(metrics: &str, name: &str) -> Option<(f64, f64)> {
    let pick = |suffix: &str| {
        metrics.lines().find_map(|l| {
            let rest = l.strip_prefix(&format!("{name}{suffix}"))?;
            rest.trim().rsplit(' ').next()?.parse::<f64>().ok()
        })
    };
    Some((pick("_sum")?, pick("_count")?))
}

#[cfg(test)]
mod tests {
    #[test]
    fn parses_histogram_sum_count() {
        let m = "# HELP x\nindexer_detect_latency_seconds_bucket{le=\"0.5\"} 3\nindexer_detect_latency_seconds_sum 1.5\nindexer_detect_latency_seconds_count 3\n";
        assert_eq!(super::histogram_sum_count(m, "indexer_detect_latency_seconds"), Some((1.5, 3.0)));
        assert_eq!(super::histogram_sum_count(m, "nope"), None);
    }
}
