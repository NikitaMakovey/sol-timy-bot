//! Wiring: builds every component from [`Config`], runs them as tasks and
//! performs a graceful shutdown on SIGTERM / Ctrl-C.

use std::{sync::Arc, time::Duration};

use anyhow::{Context, Result};
use tokio::{sync::Notify, task::JoinSet};
use tokio_util::sync::CancellationToken;
use tracing::{error, info, warn};

use crate::{
    api::{self, ApiState},
    chain::ChainSource,
    config::Config,
    finalizer::Finalizer,
    hints::HintSource,
    ingest::{Indexer, IngestConfig},
    metrics::Metrics,
    outbox::{Dispatcher, DispatcherConfig},
    rpc::RpcChainSource,
    store::{Store, WatchKind},
    sync_state::SyncState,
};

/// How long in-flight work may take to finish after a shutdown signal.
pub const SHUTDOWN_GRACE: Duration = Duration::from_secs(30);
const FINALIZER_INTERVAL: Duration = Duration::from_secs(5);
const COMMAND_QUEUE: usize = 1024;

pub async fn run(cfg: Config) -> Result<()> {
    let store = Store::connect(&cfg.database_url).await?;
    store.migrate().await?;
    store.watch(&cfg.escrow_program_id, WatchKind::Program).await?;

    let chain: Arc<dyn ChainSource> = Arc::new(RpcChainSource::new(cfg.rpc_url.clone(), cfg.commitment));
    let cancel = CancellationToken::new();
    spawn_signal_handler(cancel.clone());
    let result = run_with(cfg, store.clone(), chain, cancel).await;
    store.pool().close().await;
    info!("timy-indexer stopped");
    result
}

/// Runs all components against the given store / chain until `cancel` fires
/// and every task has drained (bounded by [`SHUTDOWN_GRACE`]). The caller
/// owns the store's pool.
pub async fn run_with(cfg: Config, store: Store, chain: Arc<dyn ChainSource>, cancel: CancellationToken) -> Result<()> {
    let metrics = Metrics::new();
    let sync = Arc::new(SyncState::default());
    let outbox_notify = Arc::new(Notify::new());
    let watch_changed = Arc::new(Notify::new());
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::channel(COMMAND_QUEUE);

    let indexer = Arc::new(Indexer::new(
        chain.clone(),
        store.clone(),
        metrics.clone(),
        IngestConfig::new(cfg.escrow_program_id.clone(), cfg.commitment),
        sync.clone(),
        outbox_notify.clone(),
    ));
    let finalizer = Finalizer::new(chain.clone(), store.clone(), indexer.clone(), sync.clone());
    let dispatcher = Dispatcher::new(
        store.pool().clone(),
        DispatcherConfig::new(cfg.server_webhook_url.clone(), cfg.webhook_secret.clone()),
        metrics.clone(),
        outbox_notify,
    )?;

    let listener =
        tokio::net::TcpListener::bind(cfg.listen_addr).await.with_context(|| format!("bind {}", cfg.listen_addr))?;
    info!(addr = %cfg.listen_addr, rpc = %cfg.rpc_url, commitment = cfg.commitment.as_str(), "timy-indexer starting");

    let router = api::router(ApiState {
        store: store.clone(),
        metrics,
        sync,
        api_token: cfg.api_token.clone().into(),
        commands: cmd_tx.clone(),
        watch_changed: watch_changed.clone(),
    });

    let mut tasks = JoinSet::new();
    {
        let cancel = cancel.clone();
        tasks.spawn(async move {
            let shutdown = cancel.clone();
            if let Err(e) =
                axum::serve(listener, router).with_graceful_shutdown(async move { shutdown.cancelled().await }).await
            {
                error!(error = %e, "http server failed");
                cancel.cancel();
            }
            "http"
        });
    }
    tasks.spawn({
        let cancel = cancel.clone();
        let interval = cfg.poll_interval;
        async move {
            indexer.run(cmd_rx, interval, cancel).await;
            "ingest"
        }
    });
    tasks.spawn({
        let cancel = cancel.clone();
        async move {
            finalizer.run(FINALIZER_INTERVAL, cancel).await;
            "finalizer"
        }
    });
    tasks.spawn({
        let cancel = cancel.clone();
        async move {
            dispatcher.run(cancel).await;
            "dispatcher"
        }
    });
    match &cfg.ws_url {
        Some(ws_url) => {
            let hints = HintSource {
                ws_url: ws_url.clone(),
                commitment: cfg.commitment,
                store: store.clone(),
                commands: cmd_tx.clone(),
                watch_changed,
            };
            let cancel = cancel.clone();
            tasks.spawn(async move {
                hints.run(cancel).await;
                "hints"
            });
        }
        None => warn!("WS_URL not set: running on periodic polling only"),
    }
    drop(cmd_tx);

    // Any task ending early (e.g. the HTTP server failing to serve) stops the rest.
    let first = tasks.join_next().await;
    if !cancel.is_cancelled() {
        warn!(task = ?first.as_ref().and_then(|r| r.as_ref().ok()), "task exited unexpectedly; shutting down");
        cancel.cancel();
    }
    let drained = tokio::time::timeout(SHUTDOWN_GRACE, async {
        while let Some(r) = tasks.join_next().await {
            match r {
                Ok(name) => info!(task = name, "task finished"),
                Err(e) => error!(error = %e, "task panicked"),
            }
        }
    })
    .await;
    if drained.is_err() {
        warn!("shutdown grace period elapsed; aborting remaining tasks");
        tasks.abort_all();
    }
    Ok(())
}

fn spawn_signal_handler(cancel: CancellationToken) {
    tokio::spawn(async move {
        let ctrl_c = async {
            let _ = tokio::signal::ctrl_c().await;
        };
        #[cfg(unix)]
        let term = async {
            match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
                Ok(mut s) => {
                    s.recv().await;
                }
                Err(_) => std::future::pending::<()>().await,
            }
        };
        #[cfg(not(unix))]
        let term = std::future::pending::<()>();
        tokio::select! {
            _ = ctrl_c => info!(signal = "SIGINT", "shutdown requested"),
            _ = term => info!(signal = "SIGTERM", "shutdown requested"),
        }
        cancel.cancel();
    });
}
