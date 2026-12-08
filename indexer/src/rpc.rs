//! Production [`ChainSource`] over Solana JSON-RPC (`solana-client`
//! nonblocking `RpcClient`). Requests are sent as raw JSON so the response
//! shapes (including `context.slot`) are exactly what the decoder and fixtures
//! use.

use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use async_trait::async_trait;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::{Value, json};
use solana_client::{nonblocking::rpc_client::RpcClient, rpc_request::RpcRequest};
use solana_commitment_config::CommitmentConfig;

use crate::{
    MPL_CORE_PROGRAM_ID,
    chain::{AccountData, AccountsAtSlot, ChainSource, SignatureInfo, SignatureStatus},
    config::Commitment,
    core_asset, pubkey,
    tx::RpcTransaction,
};

pub struct RpcChainSource {
    client: RpcClient,
    commitment: Commitment,
}

impl RpcChainSource {
    pub fn new(url: String, commitment: Commitment) -> Self {
        let cc = match commitment {
            Commitment::Confirmed => CommitmentConfig::confirmed(),
            Commitment::Finalized => CommitmentConfig::finalized(),
        };
        Self { client: RpcClient::new_with_timeout_and_commitment(url, Duration::from_secs(30), cc), commitment }
    }

    async fn call<T: serde::de::DeserializeOwned>(&self, req: RpcRequest, params: Value) -> Result<T> {
        self.client.send::<T>(req, params).await.with_context(|| format!("rpc {req}"))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawSigInfo {
    signature: String,
    slot: u64,
    #[serde(default)]
    err: Option<Value>,
    #[serde(default)]
    block_time: Option<i64>,
    #[serde(default)]
    confirmation_status: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawStatus {
    slot: u64,
    #[serde(default)]
    err: Option<Value>,
    #[serde(default)]
    confirmation_status: Option<String>,
}

#[derive(Deserialize)]
struct Ctx {
    slot: u64,
}

#[derive(Deserialize)]
struct WithContext<T> {
    context: Ctx,
    value: T,
}

#[derive(Deserialize)]
struct RawAccount {
    owner: String,
    lamports: u64,
    /// `[base64, "base64"]`
    data: (String, String),
}

impl TryFrom<RawAccount> for AccountData {
    type Error = anyhow::Error;
    fn try_from(a: RawAccount) -> Result<Self> {
        if a.data.1 != "base64" {
            return Err(anyhow!("unexpected account encoding {}", a.data.1));
        }
        Ok(AccountData { owner: a.owner, lamports: a.lamports, data: STANDARD.decode(a.data.0)? })
    }
}

#[derive(Deserialize)]
struct RawKeyedAccount {
    pubkey: String,
    account: RawAccount,
}

#[async_trait]
impl ChainSource for RpcChainSource {
    async fn get_slot(&self) -> Result<u64> {
        self.call(RpcRequest::GetSlot, json!([{ "commitment": self.commitment.as_str() }])).await
    }

    async fn get_signatures_for_address(
        &self,
        address: &str,
        before: Option<&str>,
        until: Option<&str>,
        limit: usize,
    ) -> Result<Vec<SignatureInfo>> {
        let mut cfg = json!({ "limit": limit, "commitment": self.commitment.as_str() });
        if let Some(b) = before {
            cfg["before"] = b.into();
        }
        if let Some(u) = until {
            cfg["until"] = u.into();
        }
        let raw: Vec<RawSigInfo> = self.call(RpcRequest::GetSignaturesForAddress, json!([address, cfg])).await?;
        Ok(raw
            .into_iter()
            .map(|r| SignatureInfo {
                signature: r.signature,
                slot: r.slot,
                err: r.err.filter(|e| !e.is_null()),
                block_time: r.block_time,
                confirmation_status: r.confirmation_status,
            })
            .collect())
    }

    async fn get_transaction(&self, signature: &str) -> Result<Option<RpcTransaction>> {
        let cfg = json!({
            "encoding": "json",
            "maxSupportedTransactionVersion": 0,
            "commitment": self.commitment.as_str(),
        });
        let v: Value = self.call(RpcRequest::GetTransaction, json!([signature, cfg])).await?;
        if v.is_null() {
            return Ok(None);
        }
        Ok(Some(serde_json::from_value(v).context("decode getTransaction result")?))
    }

    async fn get_signature_statuses(&self, signatures: &[String]) -> Result<Vec<Option<SignatureStatus>>> {
        let mut out = Vec::with_capacity(signatures.len());
        // RPC limit: 256 signatures per request.
        for chunk in signatures.chunks(256) {
            let r: WithContext<Vec<Option<RawStatus>>> = self
                .call(RpcRequest::GetSignatureStatuses, json!([chunk, { "searchTransactionHistory": true }]))
                .await?;
            out.extend(r.value.into_iter().map(|s| {
                s.map(|s| SignatureStatus {
                    slot: s.slot,
                    err: s.err.filter(|e| !e.is_null()),
                    confirmation_status: s.confirmation_status,
                })
            }));
        }
        Ok(out)
    }

    async fn get_multiple_accounts(
        &self,
        keys: &[String],
        min_context_slot: Option<u64>,
    ) -> Result<AccountsAtSlot<Vec<Option<AccountData>>>> {
        anyhow::ensure!(keys.len() <= 100, "getMultipleAccounts accepts at most 100 keys");
        let mut cfg = json!({ "encoding": "base64", "commitment": self.commitment.as_str() });
        if let Some(min) = min_context_slot {
            // A node behind `min` answers -32016 (min context slot not reached).
            cfg["minContextSlot"] = min.into();
        }
        let r: WithContext<Vec<Option<RawAccount>>> =
            self.call(RpcRequest::GetMultipleAccounts, json!([keys, cfg])).await?;
        if let Some(min) = min_context_slot {
            anyhow::ensure!(r.context.slot >= min, "getMultipleAccounts answered at slot {} < {min}", r.context.slot);
        }
        let value = r.value.into_iter().map(|a| a.map(AccountData::try_from).transpose()).collect::<Result<_>>()?;
        Ok(AccountsAtSlot { slot: r.context.slot, value })
    }

    async fn minimum_ledger_slot(&self) -> Result<u64> {
        self.call(RpcRequest::MinimumLedgerSlot, json!([])).await
    }

    async fn is_blockhash_valid(&self, blockhash: &str) -> Result<bool> {
        let r: WithContext<bool> = self
            .call(RpcRequest::IsBlockhashValid, json!([blockhash, { "commitment": self.commitment.as_str() }]))
            .await?;
        Ok(r.value)
    }

    async fn get_core_assets_by_collection(
        &self,
        collection: &str,
    ) -> Result<AccountsAtSlot<Vec<(String, AccountData)>>> {
        let coll = pubkey::decode(collection).ok_or_else(|| anyhow!("invalid collection {collection}"))?;
        let filters = json!([
            { "memcmp": { "offset": 0, "bytes": bs58::encode([core_asset::KEY_ASSET_V1]).into_string(), "encoding": "base58" } },
            { "memcmp": {
                "offset": core_asset::ASSET_UPDATE_AUTHORITY_OFFSET,
                "bytes": bs58::encode(core_asset::collection_memcmp_bytes(&coll)).into_string(),
                "encoding": "base58",
            } },
        ]);
        let cfg = json!({
            "encoding": "base64",
            "commitment": self.commitment.as_str(),
            "withContext": true,
            "filters": filters,
        });
        let r: WithContext<Vec<RawKeyedAccount>> =
            self.call(RpcRequest::GetProgramAccounts, json!([MPL_CORE_PROGRAM_ID, cfg])).await?;
        let value =
            r.value.into_iter().map(|k| Ok((k.pubkey, AccountData::try_from(k.account)?))).collect::<Result<_>>()?;
        Ok(AccountsAtSlot { slot: r.context.slot, value })
    }
}
