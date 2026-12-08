//! Serde model of a `getTransaction` result requested with
//! `{"encoding":"json","maxSupportedTransactionVersion":0}`.
//!
//! Only the fields the indexer needs are modelled; unknown fields are ignored
//! so newer RPC versions (e.g. `costUnits`, `transactionIndex`) parse fine.

use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RpcTransaction {
    pub slot: u64,
    #[serde(default)]
    pub block_time: Option<i64>,
    #[serde(default)]
    pub meta: Option<TxMeta>,
    pub transaction: EncodedTransaction,
    /// `"legacy"` or `0`.
    #[serde(default)]
    pub version: Option<Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TxMeta {
    #[serde(default)]
    pub err: Option<Value>,
    #[serde(default)]
    pub fee: u64,
    #[serde(default)]
    pub log_messages: Option<Vec<String>>,
    #[serde(default)]
    pub loaded_addresses: Option<LoadedAddresses>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct LoadedAddresses {
    #[serde(default)]
    pub writable: Vec<String>,
    #[serde(default)]
    pub readonly: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct EncodedTransaction {
    pub signatures: Vec<String>,
    pub message: Message,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    pub account_keys: Vec<String>,
    pub header: MessageHeader,
    pub instructions: Vec<CompiledInstruction>,
    #[serde(default)]
    pub recent_blockhash: Option<String>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageHeader {
    pub num_required_signatures: u8,
    pub num_readonly_signed_accounts: u8,
    pub num_readonly_unsigned_accounts: u8,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompiledInstruction {
    pub program_id_index: u16,
    #[serde(default)]
    pub accounts: Vec<u16>,
    /// base58-encoded instruction data.
    pub data: String,
}

/// Resolved account-key list (static keys followed by lookup-table loaded
/// writable then readonly keys — the runtime ordering for v0 messages) with
/// signer / writable flags.
#[derive(Debug, Clone)]
pub struct AccountKeys {
    keys: Vec<String>,
    header: MessageHeader,
    static_len: usize,
    loaded_writable_len: usize,
}

impl AccountKeys {
    pub fn get(&self, index: usize) -> Option<&str> {
        self.keys.get(index).map(String::as_str)
    }

    pub fn len(&self) -> usize {
        self.keys.len()
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &str> {
        self.keys.iter().map(String::as_str)
    }

    pub fn contains(&self, key: &str) -> bool {
        self.keys.iter().any(|k| k == key)
    }

    pub fn is_signer(&self, index: usize) -> bool {
        index < self.header.num_required_signatures as usize
    }

    pub fn is_writable(&self, index: usize) -> bool {
        let h = self.header;
        let signers = h.num_required_signatures as usize;
        if index < signers {
            return index < signers.saturating_sub(h.num_readonly_signed_accounts as usize);
        }
        if index < self.static_len {
            return index < self.static_len.saturating_sub(h.num_readonly_unsigned_accounts as usize);
        }
        index < self.static_len + self.loaded_writable_len
    }
}

impl RpcTransaction {
    pub fn signature(&self) -> Option<&str> {
        self.transaction.signatures.first().map(String::as_str)
    }

    pub fn is_failed(&self) -> bool {
        self.meta.as_ref().and_then(|m| m.err.as_ref()).is_some_and(|e| !e.is_null())
    }

    pub fn err(&self) -> Option<&Value> {
        self.meta.as_ref().and_then(|m| m.err.as_ref()).filter(|e| !e.is_null())
    }

    pub fn logs(&self) -> &[String] {
        self.meta.as_ref().and_then(|m| m.log_messages.as_deref()).unwrap_or(&[])
    }

    pub fn account_keys(&self) -> AccountKeys {
        let msg = &self.transaction.message;
        let loaded = self.meta.as_ref().and_then(|m| m.loaded_addresses.clone()).unwrap_or_default();
        let static_len = msg.account_keys.len();
        let loaded_writable_len = loaded.writable.len();
        let mut keys = msg.account_keys.clone();
        keys.extend(loaded.writable);
        keys.extend(loaded.readonly);
        AccountKeys { keys, header: msg.header, static_len, loaded_writable_len }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> RpcTransaction {
        let path = format!("{}/tests/fixtures/{name}.json", env!("CARGO_MANIFEST_DIR"));
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    #[test]
    fn legacy_flags() {
        let tx = fixture("escrow_buy");
        let keys = tx.account_keys();
        assert_eq!(keys.len(), 10);
        assert!(keys.is_signer(0) && keys.is_writable(0));
        assert!((1..5).all(|i| !keys.is_signer(i) && keys.is_writable(i)));
        // last five (programs, collection, …) are readonly unsigned
        assert!((5..10).all(|i| !keys.is_signer(i) && !keys.is_writable(i)));
        assert!(!tx.is_failed());
    }

    #[test]
    fn v0_loaded_addresses_resolve_after_static_keys() {
        let tx = fixture("v0_lookup_table");
        assert_eq!(tx.version, Some(Value::from(0)));
        let keys = tx.account_keys();
        assert_eq!(keys.len(), 6);
        assert_eq!(keys.get(4), Some("3j58uM648AgXfvHUndtn7XXG7JiEG9MqfRqt2dUTeQiy"));
        assert!(keys.is_writable(4) && keys.is_writable(5));
        assert!(!keys.is_writable(1) && !keys.is_signer(4));
    }

    #[test]
    fn failed_tx_detected() {
        let tx = fixture("failed_tx");
        assert!(tx.is_failed());
        assert_eq!(tx.err().unwrap()["InstructionError"][1]["Custom"], 1);
    }
}
