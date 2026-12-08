//! Memo payments (legacy treasury mode): a top-level SPL Memo whose text is an
//! order id plus top-level System transfers to a watched payout wallet.
//!
//! Rules:
//! * Memo text is trimmed; it is an order id when it is 1–64 chars of
//!   `[A-Za-z0-9_-]` (server ids are cuids). Other memos (wallet banners such
//!   as "Sent via Solflare") are ignored.
//! * Exactly one distinct order id must be present; several distinct ones make
//!   the binding ambiguous and nothing is emitted (warning).
//! * Lamports are summed per watched payout wallet across all top-level
//!   `Transfer` / `TransferWithSeed` instructions; one event per payout,
//!   `ix_index` = index of the first transfer to it. Underpayment is the
//!   server's call — the indexer reports what was paid.
//! * `payer` is the fee payer (account 0), matching the server's check.

use std::collections::{BTreeMap, HashSet};

use crate::{
    MEMO_PROGRAM_ID, MEMO_V1_PROGRAM_ID, SYSTEM_PROGRAM_ID,
    events::{DecodedEvent, EventData},
    tx::{AccountKeys, RpcTransaction},
};

const SYSTEM_IX_TRANSFER: u32 = 2;
const SYSTEM_IX_TRANSFER_WITH_SEED: u32 = 11;

pub fn is_order_id(text: &str) -> bool {
    (1..=64).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Returns `(destination account index, lamports)` for a System transfer.
fn system_transfer(data: &[u8], accounts: &[u16]) -> Option<(usize, u64)> {
    let tag = u32::from_le_bytes(data.get(..4)?.try_into().ok()?);
    let lamports = u64::from_le_bytes(data.get(4..12)?.try_into().ok()?);
    let dest = match tag {
        SYSTEM_IX_TRANSFER if data.len() == 12 => *accounts.get(1)?,
        SYSTEM_IX_TRANSFER_WITH_SEED => *accounts.get(2)?,
        _ => return None,
    };
    Some((dest as usize, lamports))
}

pub fn decode_payments(
    tx: &RpcTransaction,
    keys: &AccountKeys,
    payout_wallets: &HashSet<String>,
) -> Result<Vec<DecodedEvent>, String> {
    let mut order_ids: Vec<String> = Vec::new();
    // payout -> (first ix index, total lamports); BTreeMap for deterministic output
    let mut paid: BTreeMap<&str, (u32, u64)> = BTreeMap::new();

    for (i, ix) in tx.transaction.message.instructions.iter().enumerate() {
        let Some(program) = keys.get(ix.program_id_index as usize) else { continue };
        if program == MEMO_PROGRAM_ID || program == MEMO_V1_PROGRAM_ID {
            let Ok(bytes) = bs58::decode(&ix.data).into_vec() else { continue };
            let Ok(text) = std::str::from_utf8(&bytes) else { continue };
            let text = text.trim();
            if is_order_id(text) && !order_ids.iter().any(|o| o == text) {
                order_ids.push(text.to_owned());
            }
        } else if program == SYSTEM_PROGRAM_ID {
            let Ok(data) = bs58::decode(&ix.data).into_vec() else { continue };
            let Some((dest, lamports)) = system_transfer(&data, &ix.accounts) else { continue };
            let Some(dest) = keys.get(dest) else { continue };
            if payout_wallets.contains(dest) {
                let entry = paid.entry(dest).or_insert((i as u32, 0));
                entry.1 = entry.1.saturating_add(lamports);
            }
        }
    }

    if paid.is_empty() || order_ids.is_empty() {
        return Ok(Vec::new());
    }
    if order_ids.len() > 1 {
        return Err(format!("ambiguous payment: {} distinct order-id memos {:?}", order_ids.len(), order_ids));
    }
    let order_id = order_ids.remove(0);
    let payer = keys.get(0).unwrap_or_default().to_owned();
    Ok(paid
        .into_iter()
        .map(|(pay_to, (ix_index, lamports))| DecodedEvent {
            ix_index,
            data: EventData::Payment {
                order_id: order_id.clone(),
                payer: payer.clone(),
                pay_to: pay_to.to_owned(),
                lamports,
            },
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_id_shape() {
        assert!(is_order_id("cmd3k9x2q0001ab12cdef3456"));
        assert!(is_order_id("order_1-A"));
        assert!(!is_order_id(""));
        assert!(!is_order_id("Sent via Solflare"));
        assert!(!is_order_id(&"a".repeat(65)));
        assert!(!is_order_id("ünïcode"));
    }

    #[test]
    fn system_transfer_parsing() {
        let mut d = 2u32.to_le_bytes().to_vec();
        d.extend(7u64.to_le_bytes());
        assert_eq!(system_transfer(&d, &[0, 1]), Some((1, 7)));
        assert_eq!(system_transfer(&d, &[0]), None);
        let mut s = 11u32.to_le_bytes().to_vec();
        s.extend(9u64.to_le_bytes());
        s.extend([4, 0, 0, 0, 0, 0, 0, 0, b's', b'e', b'e', b'd']);
        assert_eq!(system_transfer(&s, &[0, 1, 2]), Some((2, 9)));
        let mut c = 0u32.to_le_bytes().to_vec(); // CreateAccount is not a payment
        c.extend([0u8; 48]);
        assert_eq!(system_transfer(&c, &[0, 1]), None);
    }
}
