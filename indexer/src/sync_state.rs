//! Shared in-memory progress markers for `/health`.

use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Debug, Default)]
pub struct SyncState {
    /// Latest chain slot observed (at ingest commitment).
    chain_slot: AtomicU64,
    /// Chain slot observed at the start of the last poll round that completed
    /// for every watched address — everything up to it is indexed.
    synced_slot: AtomicU64,
}

impl SyncState {
    pub fn observe_chain_slot(&self, slot: u64) {
        self.chain_slot.fetch_max(slot, Ordering::Relaxed);
    }

    pub fn mark_synced(&self, slot: u64) {
        self.synced_slot.fetch_max(slot, Ordering::Relaxed);
        self.observe_chain_slot(slot);
    }

    pub fn chain_slot(&self) -> u64 {
        self.chain_slot.load(Ordering::Relaxed)
    }

    pub fn synced_slot(&self) -> u64 {
        self.synced_slot.load(Ordering::Relaxed)
    }

    pub fn lag_slots(&self) -> u64 {
        self.chain_slot().saturating_sub(self.synced_slot())
    }
}
