//! Finalizer: promotes `confirmed` signatures to `finalized`, and turns
//! confirmed signatures that provably vanished from the chain into `reverted`
//! events.
//!
//! A `null` from `getSignatureStatuses` alone proves nothing: nodes forget
//! signatures older than their retained ledger, and a lagging or different
//! node behind a load balancer may simply not know it yet. A signature is only
//! declared **dropped** when every one of these holds:
//!
//! 1. `getSignatureStatuses` (with history search) returns `null`;
//! 2. the chain is more than [`REVERT_AFTER_SLOTS`] slots past it (cheap
//!    pre-filter: before that its blockhash is certainly still valid);
//! 3. its slot is at or above the node's `minimumLedgerSlot` (otherwise the
//!    node cannot know — status *unknown*, left alone);
//! 4. `getTransaction` also returns `null`;
//! 5. its `recent_blockhash` is no longer valid (`isBlockhashValid == false`),
//!    so it can never land again. Rows ingested before the blockhash was
//!    recorded fall back to rule 2 alone.
//!
//! Throughput: the queue (successful confirmed txs only — failed ones carry no
//! events) is walked in keyset-paginated batches until it is exhausted or the
//! per-round time budget is spent, so the backlog cannot grow without bound
//! at a fixed batch size.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::Result;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

use crate::{
    chain::ChainSource,
    ingest::Indexer,
    store::{QueueKey, RevertedWebhook, Store, Unfinalized},
    sync_state::SyncState,
};

pub const REVERT_AFTER_SLOTS: u64 = 150;
/// Signatures per status lookup / DB page.
pub const BATCH: i64 = 256;
/// Max wall time of one `run_once` before yielding to the next tick.
pub const ROUND_BUDGET: Duration = Duration::from_secs(4);

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct FinalizeStats {
    pub checked: usize,
    pub finalized: u64,
    pub reverted: usize,
    /// Null status but not provably dropped (below the ledger floor, still
    /// fetchable, or blockhash still valid).
    pub undetermined: usize,
    pub pages: usize,
}

pub struct Finalizer {
    chain: Arc<dyn ChainSource>,
    store: Store,
    indexer: Arc<Indexer>,
    sync: Arc<SyncState>,
    revert_after_slots: u64,
    batch: i64,
    budget: Duration,
}

impl Finalizer {
    pub fn new(chain: Arc<dyn ChainSource>, store: Store, indexer: Arc<Indexer>, sync: Arc<SyncState>) -> Self {
        Self { chain, store, indexer, sync, revert_after_slots: REVERT_AFTER_SLOTS, batch: BATCH, budget: ROUND_BUDGET }
    }

    /// Smaller pages / budget (tests).
    pub fn with_paging(mut self, batch: i64, budget: Duration) -> Self {
        self.batch = batch;
        self.budget = budget;
        self
    }

    pub async fn run_once(&self) -> Result<FinalizeStats> {
        let started = Instant::now();
        let mut stats = FinalizeStats::default();
        let mut after: Option<QueueKey> = None;
        let mut chain_view: Option<(u64, u64)> = None; // (current slot, minimum ledger slot)
        loop {
            let page = self.store.unfinalized(after.as_ref(), self.batch).await?;
            if page.is_empty() {
                break;
            }
            let full = page.len() as i64 == self.batch;
            after = page.last().map(|u| (u.slot, u.signature.clone()));
            let (current_slot, ledger_floor) = match chain_view {
                Some(v) => v,
                None => {
                    let v = (self.chain.get_slot().await?, self.chain.minimum_ledger_slot().await?);
                    self.sync.observe_chain_slot(v.0);
                    *chain_view.insert(v)
                }
            };
            self.process_page(page, current_slot, ledger_floor, &mut stats).await?;
            stats.pages += 1;
            if !full || started.elapsed() >= self.budget {
                break;
            }
        }
        if stats.finalized > 0 || stats.reverted > 0 {
            info!(finalized = stats.finalized, reverted = stats.reverted, pages = stats.pages, "finality updated");
        }
        Ok(stats)
    }

    async fn process_page(
        &self,
        page: Vec<Unfinalized>,
        current_slot: u64,
        ledger_floor: u64,
        stats: &mut FinalizeStats,
    ) -> Result<()> {
        let sigs: Vec<String> = page.iter().map(|u| u.signature.clone()).collect();
        let statuses = self.chain.get_signature_statuses(&sigs).await?;
        stats.checked += sigs.len();

        let mut finalized = Vec::new();
        let mut candidates = Vec::new();
        for (u, status) in page.into_iter().zip(statuses) {
            match status {
                Some(s) if s.confirmation_status.as_deref() == Some("finalized") => finalized.push(u.signature),
                Some(_) => {}
                None if current_slot.saturating_sub(u.slot as u64) > self.revert_after_slots => candidates.push(u),
                None => {}
            }
        }
        stats.finalized += self.store.mark_finalized(&finalized).await?;

        for u in candidates {
            if !self.is_dropped(&u, ledger_floor).await? {
                stats.undetermined += 1;
                continue;
            }
            let events = self.store.revert_signature(&u.signature).await?;
            let cancelled = events.iter().filter(|e| e.webhook == RevertedWebhook::OriginalCancelled).count();
            warn!(signature = %u.signature, events = events.len(), cancelled, "confirmed transaction dropped; reverted");
            stats.reverted += 1;
            let assets: Vec<String> = events.into_iter().filter_map(|e| e.asset).collect();
            if let Err(e) = self.indexer.refresh_assets(&assets).await {
                warn!(signature = %u.signature, error = %format!("{e:#}"), "ownership refresh after revert failed");
            }
        }
        Ok(())
    }

    /// Rules 3–5 of the module docs (1–2 were checked by the caller).
    async fn is_dropped(&self, u: &Unfinalized, ledger_floor: u64) -> Result<bool> {
        if (u.slot as u64) < ledger_floor {
            debug!(signature = %u.signature, slot = u.slot, ledger_floor, "status unknown: below the node's ledger");
            return Ok(false);
        }
        if self.chain.get_transaction(&u.signature).await?.is_some() {
            debug!(signature = %u.signature, "status null but transaction still fetchable");
            return Ok(false);
        }
        match &u.recent_blockhash {
            Some(bh) if self.chain.is_blockhash_valid(bh).await? => {
                debug!(signature = %u.signature, "blockhash still valid: the tx may still land");
                Ok(false)
            }
            _ => Ok(true),
        }
    }

    pub async fn run(self, interval: Duration, cancel: CancellationToken) {
        let mut tick = tokio::time::interval(interval);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = tick.tick() => {
                    if let Err(e) = self.run_once().await {
                        warn!(error = %format!("{e:#}"), "finalizer round failed");
                    }
                }
            }
        }
        info!("finalizer stopped");
    }
}
