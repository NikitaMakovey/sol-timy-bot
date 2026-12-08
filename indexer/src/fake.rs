//! In-memory [`ChainSource`] for tests, plus a builder producing transactions
//! in the exact `getTransaction(json)` shape.
//!
//! The fake implements `getSignaturesForAddress` paging semantics faithfully
//! (newest first, `before`/`until` exclusive, `limit`), so cursor/backfill
//! logic is exercised for real. Failures can be injected per signature.

use std::{
    collections::{HashMap, HashSet},
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

use anyhow::{Result, anyhow, bail};
use async_trait::async_trait;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

use crate::{
    MEMO_PROGRAM_ID, MPL_CORE_PROGRAM_ID, SYSTEM_PROGRAM_ID,
    chain::{AccountData, AccountsAtSlot, ChainSource, SignatureInfo, SignatureStatus},
    core_asset::{self, UpdateAuthority},
    pubkey,
    tx::RpcTransaction,
};

#[derive(Default)]
struct State {
    /// address -> signatures, oldest first (reversed on read).
    by_address: HashMap<String, Vec<SignatureInfo>>,
    txs: HashMap<String, Value>,
    accounts: HashMap<String, AccountData>,
    statuses: HashMap<String, SignatureStatus>,
    /// signatures whose `getTransaction` errors (simulated RPC failure).
    failing_txs: HashSet<String>,
    /// signatures whose `getTransaction` returns null (not yet available).
    missing_txs: HashSet<String>,
    /// blockhashes that are no longer valid (`isBlockhashValid` → false).
    expired_blockhashes: HashSet<String>,
}

#[derive(Default)]
pub struct FakeChain {
    state: Mutex<State>,
    slot: AtomicU64,
    /// When non-zero, account reads are served by a node at this slot
    /// (simulates a lagging RPC backend behind a load balancer).
    accounts_slot: AtomicU64,
    minimum_ledger_slot: AtomicU64,
    pub get_transaction_calls: AtomicU64,
    pub get_signatures_calls: AtomicU64,
}

impl FakeChain {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_slot(&self, slot: u64) {
        self.slot.store(slot, Ordering::SeqCst);
    }

    /// Adds a built transaction: indexes it under every account key (as the
    /// RPC does), registers a `confirmed` status and bumps the slot.
    pub fn push_tx(&self, tx: &BuiltTx) {
        let mut st = self.state.lock().unwrap();
        let info = tx.signature_info();
        for key in &tx.mentions {
            st.by_address.entry(key.clone()).or_default().push(info.clone());
        }
        st.txs.insert(tx.signature.clone(), tx.json.clone());
        st.statuses.insert(
            tx.signature.clone(),
            SignatureStatus { slot: tx.slot, err: tx.err.clone(), confirmation_status: Some("confirmed".into()) },
        );
        drop(st);
        self.slot.fetch_max(tx.slot, Ordering::SeqCst);
    }

    pub fn set_status(&self, signature: &str, status: Option<SignatureStatus>) {
        let mut st = self.state.lock().unwrap();
        match status {
            Some(s) => st.statuses.insert(signature.to_owned(), s),
            None => st.statuses.remove(signature),
        };
    }

    pub fn set_account(&self, key: &str, account: Option<AccountData>) {
        let mut st = self.state.lock().unwrap();
        match account {
            Some(a) => st.accounts.insert(key.to_owned(), a),
            None => st.accounts.remove(key),
        };
    }

    /// Sets a Core asset owned by `owner` in `collection`.
    pub fn set_core_asset(&self, asset: &str, owner: &str, collection: &str, name: &str) {
        let data = core_asset::encode_asset(
            &pubkey::decode(owner).expect("owner"),
            &UpdateAuthority::Collection(collection.to_owned()),
            name,
            &format!("https://example.invalid/{name}.json"),
            None,
        );
        self.set_account(asset, Some(AccountData { owner: MPL_CORE_PROGRAM_ID.into(), lamports: 3_000_000, data }));
    }

    /// Serve account reads from a node at `slot` (`None` = current slot).
    pub fn set_accounts_slot(&self, slot: Option<u64>) {
        self.accounts_slot.store(slot.unwrap_or(0), Ordering::SeqCst);
    }

    pub fn set_minimum_ledger_slot(&self, slot: u64) {
        self.minimum_ledger_slot.store(slot, Ordering::SeqCst);
    }

    pub fn expire_blockhash(&self, blockhash: &str) {
        self.state.lock().unwrap().expired_blockhashes.insert(blockhash.to_owned());
    }

    /// The cluster dropped `signature`: no status, no transaction, not listed
    /// for any address, and its blockhash expired (it can never land).
    pub fn drop_tx(&self, signature: &str) {
        let mut st = self.state.lock().unwrap();
        st.statuses.remove(signature);
        for sigs in st.by_address.values_mut() {
            sigs.retain(|s| s.signature != signature);
        }
        let blockhash = st.txs.remove(signature).and_then(|tx| {
            tx["transaction"]["message"]["recentBlockhash"].as_str().map(str::to_owned)
        });
        if let Some(bh) = blockhash {
            st.expired_blockhashes.insert(bh);
        }
    }

    pub fn fail_transaction(&self, signature: &str, fail: bool) {
        let mut st = self.state.lock().unwrap();
        if fail {
            st.failing_txs.insert(signature.to_owned());
        } else {
            st.failing_txs.remove(signature);
        }
    }

    pub fn hide_transaction(&self, signature: &str, hide: bool) {
        let mut st = self.state.lock().unwrap();
        if hide {
            st.missing_txs.insert(signature.to_owned());
        } else {
            st.missing_txs.remove(signature);
        }
    }
}

#[async_trait]
impl ChainSource for FakeChain {
    async fn get_slot(&self) -> Result<u64> {
        Ok(self.slot.load(Ordering::SeqCst))
    }

    async fn get_signatures_for_address(
        &self,
        address: &str,
        before: Option<&str>,
        until: Option<&str>,
        limit: usize,
    ) -> Result<Vec<SignatureInfo>> {
        self.get_signatures_calls.fetch_add(1, Ordering::Relaxed);
        let st = self.state.lock().unwrap();
        let Some(all) = st.by_address.get(address) else { return Ok(vec![]) };
        let newest_first: Vec<&SignatureInfo> = all.iter().rev().collect();
        let start = match before {
            Some(b) => match newest_first.iter().position(|s| s.signature == b) {
                Some(i) => i + 1,
                None => bail!("fake: unknown `before` signature {b}"),
            },
            None => 0,
        };
        let mut out = Vec::new();
        for s in &newest_first[start..] {
            if Some(s.signature.as_str()) == until || out.len() == limit {
                break;
            }
            out.push((*s).clone());
        }
        Ok(out)
    }

    async fn get_transaction(&self, signature: &str) -> Result<Option<RpcTransaction>> {
        self.get_transaction_calls.fetch_add(1, Ordering::Relaxed);
        let st = self.state.lock().unwrap();
        if st.failing_txs.contains(signature) {
            return Err(anyhow!("fake: injected getTransaction failure for {signature}"));
        }
        if st.missing_txs.contains(signature) {
            return Ok(None);
        }
        st.txs.get(signature).map(|v| serde_json::from_value(v.clone()).map_err(Into::into)).transpose()
    }

    async fn get_signature_statuses(&self, signatures: &[String]) -> Result<Vec<Option<SignatureStatus>>> {
        let st = self.state.lock().unwrap();
        Ok(signatures.iter().map(|s| st.statuses.get(s).cloned()).collect())
    }

    async fn get_multiple_accounts(
        &self,
        keys: &[String],
        min_context_slot: Option<u64>,
    ) -> Result<AccountsAtSlot<Vec<Option<AccountData>>>> {
        anyhow::ensure!(keys.len() <= 100, "getMultipleAccounts accepts at most 100 keys");
        let slot = match self.accounts_slot.load(Ordering::SeqCst) {
            0 => self.slot.load(Ordering::SeqCst),
            lagging => lagging,
        };
        if let Some(min) = min_context_slot
            && slot < min
        {
            bail!("fake: RPC -32016 Minimum context slot has not been reached (node at {slot}, need {min})");
        }
        let st = self.state.lock().unwrap();
        Ok(AccountsAtSlot { slot, value: keys.iter().map(|k| st.accounts.get(k).cloned()).collect() })
    }

    async fn minimum_ledger_slot(&self) -> Result<u64> {
        Ok(self.minimum_ledger_slot.load(Ordering::SeqCst))
    }

    async fn is_blockhash_valid(&self, blockhash: &str) -> Result<bool> {
        Ok(!self.state.lock().unwrap().expired_blockhashes.contains(blockhash))
    }

    async fn get_core_assets_by_collection(
        &self,
        collection: &str,
    ) -> Result<AccountsAtSlot<Vec<(String, AccountData)>>> {
        let coll = pubkey::decode(collection).ok_or_else(|| anyhow!("bad collection"))?;
        let needle = core_asset::collection_memcmp_bytes(&coll);
        let off = core_asset::ASSET_UPDATE_AUTHORITY_OFFSET;
        let st = self.state.lock().unwrap();
        let mut value: Vec<(String, AccountData)> = st
            .accounts
            .iter()
            .filter(|(_, a)| {
                a.owner == MPL_CORE_PROGRAM_ID
                    && a.data.first() == Some(&core_asset::KEY_ASSET_V1)
                    && a.data.get(off..off + needle.len()) == Some(&needle[..])
            })
            .map(|(k, a)| (k.clone(), a.clone()))
            .collect();
        value.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(AccountsAtSlot { slot: self.slot.load(Ordering::SeqCst), value })
    }
}

/// Random base58 public key.
pub fn random_pubkey() -> String {
    pubkey::encode(&rand::random::<[u8; 32]>())
}

/// Random base58 signature (64 bytes).
pub fn random_signature() -> String {
    bs58::encode(rand::random::<[u8; 64]>()).into_string()
}

/// A transaction in `getTransaction(json)` shape plus metadata for the fake.
#[derive(Debug, Clone)]
pub struct BuiltTx {
    pub signature: String,
    pub slot: u64,
    pub block_time: i64,
    pub err: Option<Value>,
    pub json: Value,
    /// Every account key; the fake indexes the signature under each.
    pub mentions: Vec<String>,
}

impl BuiltTx {
    pub fn signature_info(&self) -> SignatureInfo {
        SignatureInfo {
            signature: self.signature.clone(),
            slot: self.slot,
            err: self.err.clone(),
            block_time: Some(self.block_time),
            confirmation_status: Some("confirmed".into()),
        }
    }
}

/// Builds legacy transactions with one fee payer. Accounts are laid out
/// signer-first / writable-before-readonly like a real compiled message.
pub struct TxBuilder {
    slot: u64,
    fee_payer: String,
    writable: Vec<String>,
    readonly: Vec<String>,
    ixs: Vec<(String, Vec<String>, Vec<u8>)>,
    logs: Vec<String>,
    err: Option<Value>,
}

impl TxBuilder {
    pub fn new(slot: u64, fee_payer: &str) -> Self {
        Self {
            slot,
            fee_payer: fee_payer.to_owned(),
            writable: vec![],
            readonly: vec![],
            ixs: vec![],
            logs: vec![],
            err: None,
        }
    }

    fn writable(&mut self, k: &str) {
        if k != self.fee_payer && !self.writable.iter().any(|w| w == k) {
            self.readonly.retain(|r| r != k);
            self.writable.push(k.to_owned());
        }
    }

    fn readonly(&mut self, k: &str) {
        if k != self.fee_payer && !self.writable.iter().any(|w| w == k) && !self.readonly.iter().any(|r| r == k) {
            self.readonly.push(k.to_owned());
        }
    }

    pub fn transfer(mut self, from: &str, to: &str, lamports: u64) -> Self {
        self.writable(from);
        self.writable(to);
        self.readonly(SYSTEM_PROGRAM_ID);
        let mut data = 2u32.to_le_bytes().to_vec();
        data.extend(lamports.to_le_bytes());
        self.ixs.push((SYSTEM_PROGRAM_ID.into(), vec![from.into(), to.into()], data));
        self.logs.push(format!("Program {SYSTEM_PROGRAM_ID} invoke [1]"));
        self.logs.push(format!("Program {SYSTEM_PROGRAM_ID} success"));
        self
    }

    pub fn memo(mut self, text: &str) -> Self {
        self.readonly(MEMO_PROGRAM_ID);
        self.ixs.push((MEMO_PROGRAM_ID.into(), vec![], text.as_bytes().to_vec()));
        self.logs.push(format!("Program {MEMO_PROGRAM_ID} invoke [1]"));
        self.logs.push(format!("Program log: Memo (len {}): {:?}", text.len(), text));
        self.logs.push(format!("Program {MEMO_PROGRAM_ID} success"));
        self
    }

    /// A top-level escrow instruction touching `accounts` (writable) and
    /// `readonly`, emitting `events` via `Program data:`.
    pub fn escrow_ix(mut self, program: &str, accounts: &[&str], readonly: &[&str], events: &[Vec<u8>]) -> Self {
        for a in accounts {
            self.writable(a);
        }
        for r in readonly.iter().chain([&program, &MPL_CORE_PROGRAM_ID]) {
            self.readonly(r);
        }
        let mut keys: Vec<String> = accounts.iter().map(|s| s.to_string()).collect();
        keys.extend(readonly.iter().map(|s| s.to_string()));
        self.ixs.push((program.into(), keys, vec![0u8; 8]));
        self.logs.push(format!("Program {program} invoke [1]"));
        self.logs.push(format!("Program {MPL_CORE_PROGRAM_ID} invoke [2]"));
        self.logs.push(format!("Program {MPL_CORE_PROGRAM_ID} success"));
        for e in events {
            self.logs.push(format!("Program data: {}", STANDARD.encode(e)));
        }
        self.logs.push(format!("Program {program} success"));
        self
    }

    /// A top-level precompile instruction (e.g. Ed25519SigVerify): the
    /// runtime executes it without any log line.
    pub fn precompile(mut self, program: &str) -> Self {
        self.readonly(program);
        self.ixs.push((program.into(), vec![], vec![0, 0]));
        self
    }

    /// Simulates the runtime's log limit: keeps the first `keep` log lines and
    /// appends `Log truncated`.
    pub fn truncate_logs(mut self, keep: usize) -> Self {
        self.logs.truncate(keep);
        self.logs.push("Log truncated".into());
        self
    }

    pub fn failed(mut self) -> Self {
        self.err = Some(json!({ "InstructionError": [0, { "Custom": 1 }] }));
        self
    }

    pub fn build(self) -> BuiltTx {
        let signature = random_signature();
        let mut keys = vec![self.fee_payer.clone()];
        keys.extend(self.writable.iter().cloned());
        keys.extend(self.readonly.iter().cloned());
        let idx = |k: &str| keys.iter().position(|x| x == k).expect("key registered") as u16;
        let instructions: Vec<Value> = self
            .ixs
            .iter()
            .map(|(p, accs, data)| {
                json!({
                    "programIdIndex": idx(p),
                    "accounts": accs.iter().map(|a| idx(a)).collect::<Vec<_>>(),
                    "data": bs58::encode(data).into_string(),
                    "stackHeight": 1,
                })
            })
            .collect();
        let block_time = 1_796_000_000 + self.slot as i64 / 2;
        let status = match &self.err {
            Some(e) => json!({ "Err": e }),
            None => json!({ "Ok": null }),
        };
        let n = keys.len();
        let json = json!({
            "blockTime": block_time,
            "meta": {
                "computeUnitsConsumed": 1000, "costUnits": 2000, "err": self.err, "fee": 5000,
                "innerInstructions": [], "loadedAddresses": { "readonly": [], "writable": [] },
                "logMessages": self.logs, "postBalances": vec![0u64; n], "postTokenBalances": [],
                "preBalances": vec![0u64; n], "preTokenBalances": [], "rewards": [], "status": status,
            },
            "slot": self.slot,
            "transaction": {
                "message": {
                    "accountKeys": keys,
                    "header": {
                        "numReadonlySignedAccounts": 0,
                        "numReadonlyUnsignedAccounts": self.readonly.len(),
                        "numRequiredSignatures": 1,
                    },
                    "instructions": instructions,
                    "recentBlockhash": random_pubkey(),
                },
                "signatures": [signature],
            },
            "version": "legacy",
        });
        BuiltTx { signature, slot: self.slot, block_time, err: self.err, json, mentions: keys }
    }
}
