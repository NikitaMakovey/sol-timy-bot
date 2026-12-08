//! `ChainSource`: everything the indexer reads from the chain. The production
//! implementation is [`crate::rpc::RpcChainSource`]; tests inject
//! [`crate::fake::FakeChain`].

use anyhow::Result;
use async_trait::async_trait;
use serde_json::Value;

use crate::tx::RpcTransaction;

/// One entry of `getSignaturesForAddress` (newest first).
#[derive(Debug, Clone, PartialEq)]
pub struct SignatureInfo {
    pub signature: String,
    pub slot: u64,
    pub err: Option<Value>,
    pub block_time: Option<i64>,
    pub confirmation_status: Option<String>,
}

/// One entry of `getSignatureStatuses`.
#[derive(Debug, Clone, PartialEq)]
pub struct SignatureStatus {
    pub slot: u64,
    pub err: Option<Value>,
    pub confirmation_status: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountData {
    pub owner: String,
    pub lamports: u64,
    pub data: Vec<u8>,
}

/// Accounts read at a known slot (`context.slot`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountsAtSlot<T> {
    pub slot: u64,
    pub value: T,
}

#[async_trait]
pub trait ChainSource: Send + Sync + 'static {
    /// Current slot at the source's commitment.
    async fn get_slot(&self) -> Result<u64>;

    /// Signatures involving `address`, newest first, strictly older than
    /// `before` and strictly newer than `until`.
    async fn get_signatures_for_address(
        &self,
        address: &str,
        before: Option<&str>,
        until: Option<&str>,
        limit: usize,
    ) -> Result<Vec<SignatureInfo>>;

    /// `None` when the node does not (yet) have the transaction.
    async fn get_transaction(&self, signature: &str) -> Result<Option<RpcTransaction>>;

    /// Statuses with full history search; same order/length as `signatures`.
    async fn get_signature_statuses(&self, signatures: &[String]) -> Result<Vec<Option<SignatureStatus>>>;

    /// At most 100 keys per call (RPC limit); callers chunk. With
    /// `min_context_slot`, the read must come from a node at least that far
    /// (RPC `minContextSlot`); a lagging node is an error, never stale data.
    async fn get_multiple_accounts(
        &self,
        keys: &[String],
        min_context_slot: Option<u64>,
    ) -> Result<AccountsAtSlot<Vec<Option<AccountData>>>>;

    /// Lowest slot the node still has ledger data for (`minimumLedgerSlot`).
    /// Status/transaction lookups below it say nothing about existence.
    async fn minimum_ledger_slot(&self) -> Result<u64>;

    /// Whether `blockhash` can still be used by a transaction
    /// (`isBlockhashValid`). Once false, a tx signed against it can never land.
    async fn is_blockhash_valid(&self, blockhash: &str) -> Result<bool>;

    /// `getProgramAccounts(mpl-core)` with memcmp filters `key == AssetV1` and
    /// `update_authority == Collection(collection)`.
    async fn get_core_assets_by_collection(
        &self,
        collection: &str,
    ) -> Result<AccountsAtSlot<Vec<(String, AccountData)>>>;
}
