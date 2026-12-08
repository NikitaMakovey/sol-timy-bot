//! Ingestion: cursor-based backfill of every watched address, per-signature
//! decoding, ownership refresh, and the atomic commit.
//!
//! For each watched address `getSignaturesForAddress` is paged backwards
//! (`before` = last of previous page) until the stored cursor (`until`), then
//! the collected signatures are processed oldest → newest. The cursor moves in
//! the same DB transaction as each signature's effects, so a crash resumes
//! exactly after the last committed signature.

use std::{
    collections::HashSet,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, anyhow};
use futures::{FutureExt, StreamExt, future::BoxFuture, stream};
use tokio::sync::{Notify, mpsc};
use tokio_util::sync::CancellationToken;
use tracing::{debug, error, info, instrument, warn};

use crate::{
    MPL_CORE_PROGRAM_ID,
    chain::{AccountData, ChainSource, SignatureInfo},
    config::Commitment,
    core_asset::{self, KEY_ASSET_V1},
    decoder::{self, DecodeContext},
    metrics::Metrics,
    store::{AssetBatch, AssetRow, CommitOutcome, ProcessedTx, REVIEW_DEAD_LETTER, Store, WatchKind, Watched},
    sync_state::SyncState,
    tx::RpcTransaction,
};

/// Max signatures per `getSignaturesForAddress` page (RPC maximum).
pub const SIGNATURE_PAGE_LIMIT: usize = 1000;
/// Max keys per `getMultipleAccounts`.
const ACCOUNTS_PER_CALL: usize = 100;
/// Addresses polled concurrently in one round.
const POLL_CONCURRENCY: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IngestCommand {
    /// Poll one address now (WS hint or newly watched address).
    Poll(String),
    /// Poll every watched address now (e.g. after a WS reconnect).
    PollAll,
    /// Take an ownership snapshot of a collection, then poll it.
    Snapshot(String),
}

#[derive(Debug, Clone)]
pub struct IngestConfig {
    pub escrow_program_id: String,
    pub commitment: Commitment,
    pub page_limit: usize,
}

impl IngestConfig {
    pub fn new(escrow_program_id: impl Into<String>, commitment: Commitment) -> Self {
        Self { escrow_program_id: escrow_program_id.into(), commitment, page_limit: SIGNATURE_PAGE_LIMIT }
    }
}

/// Watched-address sets the decoder and ownership logic need.
#[derive(Debug, Clone, Default)]
pub struct WatchSets {
    pub payouts: HashSet<String>,
    pub collections: HashSet<String>,
}

impl WatchSets {
    pub fn from_watched(watched: &[Watched]) -> Self {
        let mut s = WatchSets::default();
        for w in watched {
            match w.kind {
                WatchKind::Address => s.payouts.insert(w.address.clone()),
                WatchKind::Collection => s.collections.insert(w.address.clone()),
                WatchKind::Program => false,
            };
        }
        s
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PollStats {
    pub signatures: usize,
    pub new_transactions: usize,
    pub events: usize,
}

impl std::ops::AddAssign for PollStats {
    fn add_assign(&mut self, o: Self) {
        self.signatures += o.signatures;
        self.new_transactions += o.new_transactions;
        self.events += o.events;
    }
}

pub struct Indexer {
    chain: Arc<dyn ChainSource>,
    store: Store,
    metrics: Metrics,
    cfg: IngestConfig,
    sync: Arc<SyncState>,
    outbox_notify: Arc<Notify>,
}

impl Indexer {
    pub fn new(
        chain: Arc<dyn ChainSource>,
        store: Store,
        metrics: Metrics,
        cfg: IngestConfig,
        sync: Arc<SyncState>,
        outbox_notify: Arc<Notify>,
    ) -> Self {
        Self { chain, store, metrics, cfg, sync, outbox_notify }
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    /// One polling round over every watched address. Marks the round's start
    /// slot as synced only if every address completed.
    pub async fn poll_all(&self, cancel: &CancellationToken) -> Result<PollStats> {
        let slot = self.chain.get_slot().await.inspect_err(|_| self.rpc_error("get_slot"))?;
        self.sync.observe_chain_slot(slot);
        let watched = self.store.watched().await?;
        let sets = WatchSets::from_watched(&watched);
        // Boxed up front: avoids a higher-ranked-lifetime `Send` inference
        // limitation with `Stream::map` over borrowed items.
        let polls: Vec<BoxFuture<'_, (String, Result<PollStats>)>> = watched
            .iter()
            .map(|w| {
                let sets = &sets;
                async move { (w.address.clone(), self.poll_watched(w, sets, cancel).await) }.boxed()
            })
            .collect();
        let results: Vec<(String, Result<PollStats>)> =
            stream::iter(polls).buffer_unordered(POLL_CONCURRENCY).collect().await;
        let mut total = PollStats::default();
        let mut first_err = None;
        for (address, r) in results {
            match r {
                Ok(s) => total += s,
                Err(e) => {
                    warn!(%address, error = %format!("{e:#}"), "poll failed");
                    first_err.get_or_insert(e);
                }
            }
        }
        match first_err {
            Some(e) => Err(e),
            None if cancel.is_cancelled() => Ok(total),
            None => {
                self.sync.mark_synced(slot);
                Ok(total)
            }
        }
    }

    /// Polls a single watched address (no-op if it is not watched).
    pub async fn poll_address(&self, address: &str, cancel: &CancellationToken) -> Result<PollStats> {
        let watched = self.store.watched().await?;
        let Some(w) = watched.iter().find(|w| w.address == address) else {
            return Ok(PollStats::default());
        };
        let sets = WatchSets::from_watched(&watched);
        self.poll_watched(w, &sets, cancel).await
    }

    #[instrument(skip_all, fields(address = %w.address))]
    async fn poll_watched(&self, w: &Watched, sets: &WatchSets, cancel: &CancellationToken) -> Result<PollStats> {
        // Re-read the cursor: another task may have advanced it since `w` was loaded.
        let cursor = self.store.watched_one(&w.address).await?.and_then(|w| w.cursor_signature);
        let sigs = self.new_signatures(&w.address, cursor.as_deref()).await?;
        let mut stats = PollStats::default();
        for info in sigs.iter().rev() {
            if cancel.is_cancelled() {
                debug!("shutdown requested; stopping after last committed signature");
                break;
            }
            let outcome = self
                .process_signature(&w.address, info, sets)
                .await
                .with_context(|| format!("process {}", info.signature))?;
            stats.signatures += 1;
            if let CommitOutcome::Inserted { events } = outcome {
                stats.new_transactions += 1;
                stats.events += events;
            }
        }
        if stats.signatures > 0 {
            debug!(signatures = stats.signatures, new = stats.new_transactions, events = stats.events, "polled");
        }
        Ok(stats)
    }

    /// All signatures newer than `cursor`, newest first.
    async fn new_signatures(&self, address: &str, cursor: Option<&str>) -> Result<Vec<SignatureInfo>> {
        let mut out: Vec<SignatureInfo> = Vec::new();
        loop {
            let before = out.last().map(|s| s.signature.clone());
            let page = self
                .chain
                .get_signatures_for_address(address, before.as_deref(), cursor, self.cfg.page_limit)
                .await
                .inspect_err(|_| self.rpc_error("get_signatures_for_address"))?;
            let full = page.len() == self.cfg.page_limit;
            out.extend(page);
            if !full {
                return Ok(out);
            }
        }
    }

    /// Decodes and commits one signature seen via `address`.
    pub async fn process_signature(
        &self,
        address: &str,
        info: &SignatureInfo,
        sets: &WatchSets,
    ) -> Result<CommitOutcome> {
        let commitment = match self.cfg.commitment {
            Commitment::Finalized => Commitment::Finalized,
            Commitment::Confirmed => Commitment::from_confirmation_status(info.confirmation_status.as_deref()),
        };
        let mut processed = ProcessedTx {
            signature: info.signature.clone(),
            slot: info.slot,
            block_time: info.block_time,
            err: info.err.clone(),
            commitment,
            recent_blockhash: None,
            review: None,
            events: Vec::new(),
            assets: AssetBatch::default(),
        };

        // Failed txs never need `getTransaction` (nothing is decoded from them),
        // so skip the `is_seen` round-trip for them as well.
        if info.err.is_none() && !self.store.is_seen(&info.signature).await? {
            let tx = self
                .chain
                .get_transaction(&info.signature)
                .await
                .inspect_err(|_| self.rpc_error("get_transaction"))?
                .ok_or_else(|| anyhow!("transaction {} not available yet", info.signature))?;
            processed.slot = tx.slot;
            processed.block_time = tx.block_time.or(info.block_time);
            processed.err = tx.err().cloned();
            processed.recent_blockhash = tx.transaction.message.recent_blockhash.clone();
            if processed.err.is_none() {
                let ctx =
                    DecodeContext { escrow_program_id: &self.cfg.escrow_program_id, payout_wallets: &sets.payouts };
                let decoded = decoder::decode_transaction(&tx, ctx);
                for w in &decoded.warnings {
                    warn!(signature = %info.signature, warning = %w, "decoder warning");
                }
                let event_assets: HashSet<String> =
                    decoded.events.iter().filter_map(|e| e.data.asset().map(str::to_owned)).collect();
                let candidates = touched_asset_candidates(&tx, &event_assets, sets);
                processed.events = decoded.events;
                processed.review = decoded.review;
                // Pinned to the tx slot: a lagging RPC node must not hand us
                // pre-transaction ownership that nothing would ever correct.
                processed.assets = self.fetch_assets(&candidates, &event_assets, sets, Some(tx.slot)).await?;
            }
        }

        let outcome = match self.store.commit_signature(address, &processed).await {
            Ok(o) => o,
            Err(e) => match deterministic_db_error(&e) {
                // Bad data, not a transient fault: retrying would fail forever
                // and stall every address this tx touches. Park it instead.
                Some(reason) => {
                    error!(signature = %processed.signature, %reason, "commit failed deterministically; dead-lettered");
                    self.metrics.tx_review.with_label_values(&[REVIEW_DEAD_LETTER]).inc();
                    return self.store.commit_dead_letter(address, &processed, &reason).await;
                }
                None => return Err(e),
            },
        };
        if outcome == CommitOutcome::RelandedAfterRevert {
            error!(signature = %processed.signature, "signature re-landed after it was reverted; flagged for review");
            self.metrics.tx_review.with_label_values(&[crate::store::REVIEW_RELANDED]).inc();
        }
        if let CommitOutcome::Inserted { .. } = outcome
            && let Some(reason) = &processed.review
        {
            error!(signature = %processed.signature, %reason, "transaction committed for manual review");
            self.metrics.tx_review.with_label_values(&[reason.as_str()]).inc();
        }
        if let CommitOutcome::Inserted { events } = outcome {
            self.metrics.tx_processed.inc();
            for ev in &processed.events {
                self.metrics.events_emitted.with_label_values(&[ev.data.kind().as_str()]).inc();
            }
            if let Some(bt) = processed.block_time {
                let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs_f64();
                self.metrics.detect_latency_seconds.observe((now - bt as f64).max(0.0));
            }
            if events > 0 {
                self.outbox_notify.notify_one();
                info!(signature = %processed.signature, slot = processed.slot, events, "events committed");
            }
        }
        Ok(outcome)
    }

    /// Reads candidate accounts and turns Core assets into an ownership batch
    /// (one batch per `getMultipleAccounts` call, each with its own slot).
    async fn fetch_assets(
        &self,
        candidates: &[String],
        event_assets: &HashSet<String>,
        sets: &WatchSets,
        min_context_slot: Option<u64>,
    ) -> Result<AssetBatch> {
        let mut batch = AssetBatch::default();
        let mut slot: Option<u64> = None;
        for chunk in candidates.chunks(ACCOUNTS_PER_CALL) {
            let r = self
                .chain
                .get_multiple_accounts(chunk, min_context_slot)
                .await
                .inspect_err(|_| self.rpc_error("get_multiple_accounts"))?;
            if let Some(min) = min_context_slot {
                anyhow::ensure!(r.slot >= min, "account read at slot {} is older than the tx slot {min}", r.slot);
            }
            // All chunks are labelled with the oldest read slot: conservative
            // (a newer concurrent update can still win) and never newer than
            // the data actually read.
            slot = Some(slot.map_or(r.slot, |s| s.min(r.slot)));
            for (key, account) in chunk.iter().zip(r.value) {
                classify_account(key, account.as_ref(), event_assets, sets, &mut batch);
            }
        }
        batch.slot = slot.unwrap_or_default();
        Ok(batch)
    }

    /// Re-reads `assets` and applies their current state (used after reverts).
    pub async fn refresh_assets(&self, assets: &[String]) -> Result<()> {
        if assets.is_empty() {
            return Ok(());
        }
        let watched = self.store.watched().await?;
        let sets = WatchSets::from_watched(&watched);
        let forced: HashSet<String> = assets.iter().cloned().collect();
        let batch = self.fetch_assets(assets, &forced, &sets, None).await?;
        self.store.upsert_assets(&batch).await
    }

    /// Full ownership snapshot of a collection via `getProgramAccounts`.
    #[instrument(skip(self))]
    pub async fn snapshot_collection(&self, collection: &str) -> Result<usize> {
        let r = self
            .chain
            .get_core_assets_by_collection(collection)
            .await
            .inspect_err(|_| self.rpc_error("get_program_accounts"))?;
        let mut batch = AssetBatch { slot: r.slot, ..Default::default() };
        for (key, account) in &r.value {
            match core_asset::parse_asset(&account.data) {
                Ok(a) if a.collection() == Some(collection) => batch.upserts.push(AssetRow {
                    id: key.clone(),
                    collection: Some(collection.to_owned()),
                    owner: a.owner,
                    name: a.name,
                    uri: a.uri,
                }),
                Ok(_) => {}
                Err(e) => warn!(asset = %key, error = %e, "unparseable Core asset in snapshot"),
            }
        }
        let n = batch.upserts.len();
        self.store.upsert_assets(&batch).await?;
        self.store.mark_snapshot(collection, r.slot).await?;
        info!(assets = n, slot = r.slot, "collection snapshot applied");
        Ok(n)
    }

    /// Main loop: periodic rounds + on-demand commands, until cancelled.
    pub async fn run(
        self: Arc<Self>,
        mut commands: mpsc::Receiver<IngestCommand>,
        poll_interval: Duration,
        cancel: CancellationToken,
    ) {
        match self.store.watched().await {
            Ok(watched) => {
                for w in watched.iter().filter(|w| w.kind == WatchKind::Collection) {
                    if let Err(e) = self.snapshot_collection(&w.address).await {
                        warn!(collection = %w.address, error = %format!("{e:#}"), "initial snapshot failed");
                    }
                }
            }
            Err(e) => warn!(error = %format!("{e:#}"), "could not load watch list"),
        }
        let mut tick = tokio::time::interval(poll_interval);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = tick.tick() => {
                    if let Err(e) = self.poll_all(&cancel).await {
                        warn!(error = %format!("{e:#}"), "poll round incomplete");
                    }
                }
                cmd = commands.recv() => {
                    let Some(cmd) = cmd else { break };
                    let mut batch = vec![cmd];
                    while let Ok(c) = commands.try_recv() {
                        if !batch.contains(&c) {
                            batch.push(c);
                        }
                    }
                    self.handle_commands(batch, &cancel).await;
                }
            }
        }
        info!("ingest loop stopped");
    }

    async fn handle_commands(&self, cmds: Vec<IngestCommand>, cancel: &CancellationToken) {
        if cmds.contains(&IngestCommand::PollAll) {
            if let Err(e) = self.poll_all(cancel).await {
                warn!(error = %format!("{e:#}"), "poll round incomplete");
            }
        }
        for cmd in cmds {
            if cancel.is_cancelled() {
                return;
            }
            let r = match &cmd {
                IngestCommand::PollAll => continue,
                IngestCommand::Poll(a) => self.poll_address(a, cancel).await.map(|_| ()),
                IngestCommand::Snapshot(c) => match self.snapshot_collection(c).await {
                    Ok(_) => self.poll_address(c, cancel).await.map(|_| ()),
                    Err(e) => Err(e),
                },
            };
            if let Err(e) = r {
                warn!(command = ?cmd, error = %format!("{e:#}"), "ingest command failed");
            }
        }
    }

    fn rpc_error(&self, op: &str) {
        self.metrics.rpc_errors.with_label_values(&[op]).inc();
    }
}

/// `Some(reason)` when `e` is a Postgres data exception (SQLSTATE class 22) or
/// integrity violation (class 23): the same input will fail the same way on
/// every retry.
pub fn deterministic_db_error(e: &anyhow::Error) -> Option<String> {
    e.chain().find_map(|c| c.downcast_ref::<sqlx::Error>()).and_then(|e| match e {
        sqlx::Error::Database(d) => d
            .code()
            .filter(|c| c.starts_with("22") || c.starts_with("23"))
            .map(|c| format!("SQLSTATE {c}: {}", d.message())),
        _ => None,
    })
}

/// Accounts whose Core asset state may have changed in `tx`: assets named by
/// escrow events, plus — when the tx references a watched collection — every
/// writable account that is not an invoked program or the collection itself.
pub fn touched_asset_candidates(tx: &RpcTransaction, event_assets: &HashSet<String>, sets: &WatchSets) -> Vec<String> {
    let mut out: Vec<String> = event_assets.iter().cloned().collect();
    let keys = tx.account_keys();
    if keys.iter().any(|k| sets.collections.contains(k)) {
        let programs: HashSet<&str> = tx
            .transaction
            .message
            .instructions
            .iter()
            .filter_map(|ix| keys.get(ix.program_id_index as usize))
            .collect();
        for (i, k) in keys.iter().enumerate() {
            if i > 0
                && keys.is_writable(i)
                && !programs.contains(k)
                && !sets.collections.contains(k)
                && !out.iter().any(|o| o == k)
            {
                out.push(k.to_owned());
            }
        }
    }
    out.sort();
    out
}

fn classify_account(
    key: &str,
    account: Option<&AccountData>,
    event_assets: &HashSet<String>,
    sets: &WatchSets,
    batch: &mut AssetBatch,
) {
    let Some(account) = account else {
        // Closed account: if we tracked it as an asset, it is gone.
        batch.burned.push(key.to_owned());
        return;
    };
    if account.owner != MPL_CORE_PROGRAM_ID {
        return;
    }
    if core_asset::account_key(&account.data) != Some(KEY_ASSET_V1) {
        // Burned Core assets are left as a 1-byte `Uninitialized` account.
        if core_asset::account_key(&account.data) == Some(0) {
            batch.burned.push(key.to_owned());
        }
        return;
    }
    match core_asset::parse_asset(&account.data) {
        Ok(a) => {
            let relevant = event_assets.contains(key) || a.collection().is_some_and(|c| sets.collections.contains(c));
            if relevant {
                batch.upserts.push(AssetRow {
                    id: key.to_owned(),
                    collection: a.collection().map(str::to_owned),
                    owner: a.owner,
                    name: a.name,
                    uri: a.uri,
                });
            }
        }
        Err(e) => warn!(asset = %key, error = %e, "unparseable Core asset"),
    }
}
