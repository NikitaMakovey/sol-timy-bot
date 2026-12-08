//! Full stack bring-up / tear-down: validator → Postgres DB → webhook sink → indexer.

use std::{net::SocketAddr, path::PathBuf, time::Duration};

use anyhow::{Context, Result};

use crate::{
    chain::Chain,
    indexer::{IndexerConfig, IndexerProc},
    postgres::TestDb,
    sink::Sink,
    validator::{Validator, ValidatorConfig},
};

#[derive(Debug, Clone)]
pub struct HarnessOptions {
    /// Sub-directory of [`crate::work_dir`] and part of the DB name.
    pub label: String,
    /// Indexer periodic poll interval (WS hints trigger immediate polls).
    pub poll_interval_ms: u64,
    /// Enable WebSocket `logsSubscribe` hints.
    pub ws_hints: bool,
}

impl HarnessOptions {
    pub fn new(label: &str) -> Self {
        Self { label: label.to_owned(), poll_interval_ms: 2_000, ws_hints: true }
    }
}

pub struct Harness {
    pub work: PathBuf,
    pub validator: Validator,
    pub chain: Chain,
    pub db: TestDb,
    pub sink: Sink,
    pub indexer: IndexerProc,
    pub webhook_secret: String,
    pub api_token: String,
    opts: HarnessOptions,
}

fn free_port() -> Result<SocketAddr> {
    let l = std::net::TcpListener::bind("127.0.0.1:0")?;
    Ok(l.local_addr()?)
}

fn random_secret(prefix: &str) -> String {
    format!("{prefix}-{:032x}", rand::random::<u128>())
}

impl Harness {
    pub async fn start(opts: HarnessOptions) -> Result<Self> {
        let work = crate::work_dir().join(&opts.label);
        std::fs::create_dir_all(&work).with_context(|| format!("create {}", work.display()))?;

        let vcfg = ValidatorConfig::new(&work);
        let validator = Validator::start(vcfg).await.context("start solana-test-validator")?;
        let chain = Chain::new(&validator.cfg.rpc_url());
        let db = TestDb::create(&opts.label).await.context("create Postgres database")?;
        let webhook_secret = random_secret("whsec");
        let api_token = random_secret("tok");
        let sink = Sink::start(&webhook_secret).await?;
        let indexer = IndexerProc::start(Self::indexer_config(
            &opts,
            &validator,
            &db,
            &sink,
            &webhook_secret,
            &api_token,
            &work,
            "indexer",
        )?)
        .await
        .context("start timy-indexer")?;
        Ok(Self { work, validator, chain, db, sink, indexer, webhook_secret, api_token, opts })
    }

    #[allow(clippy::too_many_arguments)]
    fn indexer_config(
        opts: &HarnessOptions,
        validator: &Validator,
        db: &TestDb,
        sink: &Sink,
        secret: &str,
        token: &str,
        work: &std::path::Path,
        name: &str,
    ) -> Result<IndexerConfig> {
        Ok(IndexerConfig {
            bin: crate::indexer::default_bin(),
            rpc_url: validator.cfg.rpc_url(),
            ws_url: opts.ws_hints.then(|| validator.cfg.ws_url()),
            database_url: db.url.clone(),
            webhook_url: sink.url.clone(),
            webhook_secret: secret.to_owned(),
            api_token: token.to_owned(),
            listen: free_port()?,
            poll_interval_ms: opts.poll_interval_ms,
            log_path: work.join(format!("{name}.log")),
        })
    }

    /// A second, independent indexer (own DB + own sink) against the same validator.
    pub async fn start_extra_indexer(&self, name: &str) -> Result<ExtraIndexer> {
        let db = TestDb::create(&format!("{}_{name}", self.opts.label)).await?;
        let sink = Sink::start(&self.webhook_secret).await?;
        let cfg = Self::indexer_config(
            &self.opts,
            &self.validator,
            &db,
            &sink,
            &self.webhook_secret,
            &self.api_token,
            &self.work,
            name,
        )?;
        let indexer = IndexerProc::start(cfg).await?;
        Ok(ExtraIndexer { db, sink, indexer })
    }

    /// Graceful indexer stop (SIGTERM), validator kill, DB drop.
    pub async fn teardown(mut self) -> Result<()> {
        if self.indexer.pid().is_some() {
            let status = self.indexer.terminate().await?;
            anyhow::ensure!(status.success(), "indexer exited with {status} on SIGTERM");
        }
        self.validator.stop().await?;
        // Give Postgres a moment to see the indexer's connections close.
        tokio::time::sleep(Duration::from_millis(200)).await;
        self.db.drop_db().await
    }
}

pub struct ExtraIndexer {
    pub db: TestDb,
    pub sink: Sink,
    pub indexer: IndexerProc,
}

impl ExtraIndexer {
    pub async fn teardown(mut self) -> Result<()> {
        self.indexer.terminate().await?;
        self.db.drop_db().await
    }
}
