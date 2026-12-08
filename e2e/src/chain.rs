//! Chain-side helpers: funding, mpl-core collection/asset creation (hand-encoded,
//! same encoders as escrow/tests), escrow operations via `timy-escrow-client`,
//! memo payments, and a batched signature-status watcher used by the load test.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use futures_util::{StreamExt, future::try_join_all};
use solana_client::nonblocking::{pubsub_client::PubsubClient, rpc_client::RpcClient};
use solana_commitment_config::CommitmentConfig;
use solana_hash::Hash;
use solana_keypair::Keypair;
use solana_rpc_client_api::config::{RpcSendTransactionConfig, RpcSignatureSubscribeConfig};
use solana_signature::Signature;
use solana_signer::Signer;
use solana_transaction::Transaction;
use solana_transaction_error::TransactionError;
use solana_transaction_status_client_types::TransactionConfirmationStatus;
use timy_escrow_client::{self as client, AccountMeta, Instruction, MPL_CORE_ID, Pubkey, SYSTEM_PROGRAM_ID};
use tokio::sync::oneshot;

pub const LAMPORTS_PER_SOL: u64 = 1_000_000_000;
pub const MEMO_PROGRAM_ID: Pubkey = Pubkey::from_str_const("MemoSq4gqABAXKb96qnH8TysNcWxMyWCqXgDLGmfcHr");

/// mpl-core instruction discriminators (`MplAssetInstruction` variant indices).
pub mod mpl_core {
    pub const CREATE_V1: u8 = 0;
    pub const CREATE_COLLECTION_V1: u8 = 1;

    pub fn borsh_string(out: &mut Vec<u8>, s: &str) {
        out.extend_from_slice(&(s.len() as u32).to_le_bytes());
        out.extend_from_slice(s.as_bytes());
    }
}

/// On-chain result of a transaction.
pub type TxOutcome = std::result::Result<(), TransactionError>;

/// Anchor/custom program error code of a failed transaction, if any.
pub fn custom_error(err: &TransactionError) -> Option<u32> {
    match err {
        TransactionError::InstructionError(_, solana_instruction_error::InstructionError::Custom(c)) => Some(*c),
        _ => None,
    }
}

#[derive(Clone)]
pub struct Chain {
    pub rpc: Arc<RpcClient>,
}

impl Chain {
    pub fn new(rpc_url: &str) -> Self {
        Self {
            rpc: Arc::new(RpcClient::new_with_timeout_and_commitment(
                rpc_url.to_owned(),
                Duration::from_secs(30),
                CommitmentConfig::confirmed(),
            )),
        }
    }

    pub async fn airdrop(&self, to: &Pubkey, lamports: u64) -> Result<()> {
        let sig = self.rpc.request_airdrop(to, lamports).await.context("requestAirdrop")?;
        self.wait_outcome(&sig, Duration::from_secs(30)).await?.context("airdrop failed")?;
        Ok(())
    }

    pub async fn funded_keypair(&self, lamports: u64) -> Result<Keypair> {
        let kp = Keypair::new();
        self.airdrop(&kp.pubkey(), lamports).await?;
        Ok(kp)
    }

    pub async fn blockhash(&self) -> Result<Hash> {
        Ok(self.rpc.get_latest_blockhash().await?)
    }

    /// Sign, send (with preflight) and wait for `confirmed`; on-chain errors are `Err`.
    pub async fn send(&self, ixs: &[Instruction], payer: &Keypair, extra: &[&Keypair]) -> Result<Signature> {
        let mut signers: Vec<&Keypair> = vec![payer];
        signers.extend_from_slice(extra);
        let tx = Transaction::new_signed_with_payer(ixs, Some(&payer.pubkey()), &signers, self.blockhash().await?);
        self.rpc.send_and_confirm_transaction(&tx).await.context("send_and_confirm_transaction")
    }

    /// Sign and submit with `skip_preflight` so that a doomed tx still lands
    /// (and pays its fee); returns immediately with the signature.
    pub async fn submit_unchecked(
        &self,
        ixs: &[Instruction],
        payer: &Keypair,
        extra: &[&Keypair],
        blockhash: Hash,
    ) -> Result<Signature> {
        self.send_signed_unchecked(&sign(ixs, payer, extra, blockhash)).await
    }

    /// Submit an already signed tx with `skip_preflight`.
    pub async fn send_signed_unchecked(&self, tx: &Transaction) -> Result<Signature> {
        let cfg = RpcSendTransactionConfig { skip_preflight: true, max_retries: Some(5), ..Default::default() };
        Ok(self.rpc.send_transaction_with_config(tx, cfg).await?)
    }

    /// Waits until `sig` is at least `confirmed` and returns its on-chain outcome.
    pub async fn wait_outcome(&self, sig: &Signature, timeout: Duration) -> Result<TxOutcome> {
        let deadline = Instant::now() + timeout;
        loop {
            let st = self.rpc.get_signature_statuses(&[*sig]).await?.value.remove(0);
            if let Some(st) = st
                && st.satisfies_commitment(CommitmentConfig::confirmed())
            {
                return Ok(st.status);
            }
            if Instant::now() > deadline {
                bail!("signature {sig} not confirmed within {timeout:?}");
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// Send `lamports` to each recipient, 20 transfers per tx, txs in parallel.
    pub async fn fund_many(&self, funder: &Keypair, recipients: &[Pubkey], lamports: u64) -> Result<()> {
        try_join_all(recipients.chunks(20).map(|chunk| async move {
            let ixs: Vec<Instruction> = chunk
                .iter()
                .map(|r| solana_system_interface::instruction::transfer(&funder.pubkey(), r, lamports))
                .collect();
            self.send(&ixs, funder, &[]).await
        }))
        .await?;
        Ok(())
    }

    /// `meta.logMessages` of a confirmed transaction (raw JSON-RPC).
    pub async fn tx_logs(&self, sig: &Signature) -> Result<Vec<String>> {
        let body = serde_json::json!({
            "jsonrpc": "2.0", "id": 1, "method": "getTransaction",
            "params": [sig.to_string(), { "encoding": "json", "commitment": "confirmed", "maxSupportedTransactionVersion": 0 }],
        });
        let v: serde_json::Value = reqwest::Client::new().post(self.rpc.url()).json(&body).send().await?.json().await?;
        let logs = v["result"]["meta"]["logMessages"].as_array().with_context(|| format!("no logs for {sig}: {v}"))?;
        Ok(logs.iter().filter_map(|l| l.as_str().map(str::to_owned)).collect())
    }

    pub async fn balance(&self, key: &Pubkey) -> Result<u64> {
        Ok(self.rpc.get_balance(key).await?)
    }

    /// `owner` field of a Core `AssetV1` (key byte 1, owner at [1..33]).
    pub async fn core_owner(&self, asset: &Pubkey) -> Result<Pubkey> {
        let data = self.rpc.get_account_data(asset).await?;
        ensure!(data.len() >= 33 && data[0] == 1, "{asset} is not a Core AssetV1");
        Ok(Pubkey::new_from_array(data[1..33].try_into()?))
    }

    pub async fn sale(&self, sale: &Pubkey) -> Result<client::SaleAccount> {
        Ok(client::SaleAccount::try_from_bytes(&self.rpc.get_account_data(sale).await?)?)
    }

    pub async fn receipt(&self, receipt: &Pubkey) -> Result<client::ReceiptAccount> {
        Ok(client::ReceiptAccount::try_from_bytes(&self.rpc.get_account_data(receipt).await?)?)
    }

    /// mpl-core `CreateCollectionV1` with `authority` as update authority, no plugins.
    pub async fn create_collection(&self, authority: &Keypair, name: &str) -> Result<Pubkey> {
        let collection = Keypair::new();
        let mut data = vec![mpl_core::CREATE_COLLECTION_V1];
        mpl_core::borsh_string(&mut data, name);
        mpl_core::borsh_string(&mut data, "https://example.com/collection.json");
        data.push(0); // plugins: None
        let ix = Instruction {
            program_id: MPL_CORE_ID,
            accounts: vec![
                AccountMeta::new(collection.pubkey(), true),
                AccountMeta::new_readonly(authority.pubkey(), false), // update_authority
                AccountMeta::new(authority.pubkey(), true),           // payer
                AccountMeta::new_readonly(SYSTEM_PROGRAM_ID, false),
            ],
            data,
        };
        self.send(&[ix], authority, &[&collection]).await.context("CreateCollectionV1")?;
        Ok(collection.pubkey())
    }

    /// mpl-core `CreateV1` into `collection` (signed by its update authority), owned by `owner`.
    pub async fn create_asset(
        &self,
        authority: &Keypair,
        collection: &Pubkey,
        owner: &Pubkey,
        name: &str,
    ) -> Result<Pubkey> {
        let asset = Keypair::new();
        let mut data = vec![mpl_core::CREATE_V1, 0 /* DataState::AccountState */];
        mpl_core::borsh_string(&mut data, name);
        mpl_core::borsh_string(&mut data, "https://example.com/asset.json");
        data.push(0); // plugins: None
        let ix = Instruction {
            program_id: MPL_CORE_ID,
            accounts: vec![
                AccountMeta::new(asset.pubkey(), true),
                AccountMeta::new(*collection, false),
                AccountMeta::new_readonly(authority.pubkey(), true), // authority
                AccountMeta::new(authority.pubkey(), true),          // payer
                AccountMeta::new_readonly(*owner, false),
                AccountMeta::new_readonly(MPL_CORE_ID, false), // update_authority: None (collection)
                AccountMeta::new_readonly(SYSTEM_PROGRAM_ID, false),
                AccountMeta::new_readonly(MPL_CORE_ID, false), // log_wrapper: None
            ],
            data,
        };
        self.send(&[ix], authority, &[&asset]).await.context("CreateV1")?;
        Ok(asset.pubkey())
    }

    /// `n` assets named `<prefix> #i`, created 16 at a time.
    pub async fn create_assets(
        &self,
        authority: &Keypair,
        collection: &Pubkey,
        owner: &Pubkey,
        prefix: &str,
        n: usize,
    ) -> Result<Vec<Pubkey>> {
        let mut out = Vec::with_capacity(n);
        for start in (0..n).step_by(16) {
            let names: Vec<String> = (start..n.min(start + 16)).map(|i| format!("{prefix} #{i}")).collect();
            let batch =
                try_join_all(names.iter().map(|name| self.create_asset(authority, collection, owner, name))).await?;
            out.extend(batch);
        }
        Ok(out)
    }
}

/// Sign `ixs` with `payer` (fee payer) + `extra` signers.
pub fn sign(ixs: &[Instruction], payer: &Keypair, extra: &[&Keypair], blockhash: Hash) -> Transaction {
    let mut signers: Vec<&Keypair> = vec![payer];
    signers.extend_from_slice(extra);
    Transaction::new_signed_with_payer(ixs, Some(&payer.pubkey()), &signers, blockhash)
}

/// Memo instruction (Memo v3), text = order id; the payer signs it.
pub fn memo_ix(text: &str, signer: &Pubkey) -> Instruction {
    Instruction {
        program_id: MEMO_PROGRAM_ID,
        accounts: vec![AccountMeta::new_readonly(*signer, true)],
        data: text.as_bytes().to_vec(),
    }
}

pub fn transfer_ix(from: &Pubkey, to: &Pubkey, lamports: u64) -> Instruction {
    solana_system_interface::instruction::transfer(from, to, lamports)
}

/// One escrow sale on chain: collection + deposited assets + Sale PDA.
pub struct EscrowSale {
    pub host: Keypair,
    pub payout: Pubkey,
    pub collection: Pubkey,
    pub server_event_id: String,
    pub event_id: [u8; 32],
    pub sale: Pubkey,
    pub price_lamports: u64,
    pub assets: Vec<Pubkey>,
}

impl EscrowSale {
    /// Creates host, payout (pre-funded to stay rent-exempt), collection,
    /// `n_assets` assets owned by the host and the Sale. Nothing deposited yet.
    pub async fn create(chain: &Chain, n_assets: usize, price_lamports: u64, max_per_wallet: u16) -> Result<Self> {
        let host = chain.funded_keypair(100 * LAMPORTS_PER_SOL).await?;
        let payout = Keypair::new().pubkey();
        chain.airdrop(&payout, LAMPORTS_PER_SOL).await?;
        let collection = chain.create_collection(&host, "E2E Party").await?;
        let assets = chain.create_assets(&host, &collection, &host.pubkey(), "E2E Ticket", n_assets).await?;
        let server_event_id = format!("evt_e2e_{:016x}", rand::random::<u64>());
        let event_id = client::event_id_from_server_id(&server_event_id);
        let (sale, _) = client::find_sale_pda(&host.pubkey(), &event_id);
        let ix =
            client::ix::create_sale(&host.pubkey(), &payout, &collection, event_id, price_lamports, max_per_wallet);
        chain.send(&[ix], &host, &[]).await.context("create_sale")?;
        Ok(Self { host, payout, collection, server_event_id, event_id, sale, price_lamports, assets })
    }

    /// Deposits `assets` into the Sale, 8 per tx, txs in parallel.
    pub async fn deposit(&self, chain: &Chain, assets: &[Pubkey]) -> Result<Vec<Signature>> {
        try_join_all(assets.chunks(8).map(|chunk| {
            let ixs: Vec<Instruction> = chunk
                .iter()
                .map(|a| client::ix::deposit(&self.host.pubkey(), &self.sale, &self.collection, a))
                .collect();
            async move { chain.send(&ixs, &self.host, &[]).await }
        }))
        .await
    }

    pub fn buy_ix(&self, buyer: &Pubkey, asset: &Pubkey, order_id: &str) -> Result<Instruction> {
        let order_ref = client::order_ref_from_order_id(order_id)?;
        Ok(client::ix::buy(buyer, &self.sale, &self.payout, &self.collection, asset, order_ref, self.price_lamports))
    }

    pub async fn withdraw(&self, chain: &Chain, asset: &Pubkey) -> Result<Signature> {
        let ix = client::ix::withdraw(&self.host.pubkey(), &self.sale, &self.collection, asset);
        chain.send(&[ix], &self.host, &[]).await
    }
}

/// Batched `getSignatureStatuses` poller: many concurrent waiters, one RPC call
/// per tick (≤256 signatures each). Records the instant a signature was first
/// seen at `confirmed`, so confirmation time is accurate to one tick.
type Waiters = HashMap<Signature, oneshot::Sender<(Instant, TxOutcome)>>;

#[derive(Clone)]
pub struct StatusWatcher {
    pending: Arc<Mutex<Waiters>>,
}

impl StatusWatcher {
    pub fn spawn(chain: Chain, tick: Duration) -> Self {
        let w = Self { pending: Arc::new(Mutex::new(HashMap::new())) };
        let pending = w.pending.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(tick).await;
                if Arc::strong_count(&pending) == 1 {
                    return; // every handle dropped
                }
                let sigs: Vec<Signature> = pending.lock().unwrap().keys().copied().collect();
                for chunk in sigs.chunks(256) {
                    let Ok(resp) = chain.rpc.get_signature_statuses(chunk).await else { continue };
                    let now = Instant::now();
                    let mut p = pending.lock().unwrap();
                    for (sig, st) in chunk.iter().zip(resp.value) {
                        let Some(st) = st else { continue };
                        let done = matches!(
                            st.confirmation_status,
                            Some(TransactionConfirmationStatus::Confirmed | TransactionConfirmationStatus::Finalized)
                        );
                        if done && let Some(tx) = p.remove(sig) {
                            let _ = tx.send((now, st.status));
                        }
                    }
                }
            }
        });
        w
    }

    /// Resolves with (first-seen-confirmed instant, outcome), or `None` on timeout.
    pub async fn wait(&self, sig: Signature, timeout: Duration) -> Option<(Instant, TxOutcome)> {
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(sig, tx);
        let r = tokio::time::timeout(timeout, rx).await.ok().and_then(Result::ok);
        if r.is_none() {
            self.pending.lock().unwrap().remove(&sig);
        }
        r
    }
}

/// Push-based confirmation clock: one WebSocket `signatureSubscribe`
/// (commitment `confirmed`) per signature on a shared PubSub connection —
/// the same notification path the indexer's `logsSubscribe` hint uses, so it
/// is the fair reference instant for "tx confirmed".
#[derive(Clone)]
pub struct ConfirmPush {
    pubsub: Arc<PubsubClient>,
}

impl ConfirmPush {
    pub async fn connect(ws_url: &str) -> Result<Self> {
        Ok(Self { pubsub: Arc::new(PubsubClient::new(ws_url).await.context("connect PubSub")?) })
    }

    /// Subscribes *before* the tx is sent; returns once the subscription is
    /// live. The receiver yields the instant the `confirmed` notification arrived.
    pub async fn subscribe(&self, sig: Signature) -> Result<oneshot::Receiver<Instant>> {
        let (ready_tx, ready_rx) = oneshot::channel::<Result<()>>();
        let (at_tx, at_rx) = oneshot::channel();
        let pubsub = self.pubsub.clone();
        tokio::spawn(async move {
            let cfg = RpcSignatureSubscribeConfig {
                commitment: Some(CommitmentConfig::confirmed()),
                enable_received_notification: Some(false),
            };
            match pubsub.signature_subscribe(&sig, Some(cfg)).await {
                Ok((mut stream, unsubscribe)) => {
                    let _ = ready_tx.send(Ok(()));
                    if tokio::time::timeout(Duration::from_secs(60), stream.next()).await.ok().flatten().is_some() {
                        let _ = at_tx.send(Instant::now());
                    }
                    drop(stream);
                    unsubscribe().await;
                }
                Err(e) => {
                    let _ = ready_tx.send(Err(anyhow::anyhow!("signatureSubscribe: {e}")));
                }
            }
        });
        ready_rx.await.context("subscription task died")??;
        Ok(at_rx)
    }
}
