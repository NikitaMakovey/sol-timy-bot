//! Chain events and the webhook wire format (contract §2 "Webhook → server").

use serde::Serialize;
use serde_json::{Value, json};

use crate::config::Commitment;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EventKind {
    Payment,
    EscrowPurchase,
    Deposit,
    Withdraw,
    Reverted,
}

impl EventKind {
    pub const ALL: [EventKind; 5] =
        [EventKind::Payment, EventKind::EscrowPurchase, EventKind::Deposit, EventKind::Withdraw, EventKind::Reverted];

    pub fn as_str(self) -> &'static str {
        match self {
            EventKind::Payment => "payment",
            EventKind::EscrowPurchase => "escrow_purchase",
            EventKind::Deposit => "deposit",
            EventKind::Withdraw => "withdraw",
            EventKind::Reverted => "reverted",
        }
    }
}

/// Decoded payload of one chain event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventData {
    Payment {
        order_id: String,
        payer: String,
        pay_to: String,
        lamports: u64,
    },
    EscrowPurchase {
        /// `order_ref` with trailing zero bytes stripped, as utf-8; `None` when not utf-8.
        order_id: Option<String>,
        sale: String,
        event_id: [u8; 32],
        asset: String,
        buyer: String,
        payout: String,
        price_lamports: u64,
        /// `Sale.sold` after this purchase.
        sold: u32,
    },
    Deposit {
        sale: String,
        asset: String,
        listed: u32,
    },
    Withdraw {
        sale: String,
        asset: String,
        withdrawn: u32,
    },
}

impl EventData {
    pub fn kind(&self) -> EventKind {
        match self {
            EventData::Payment { .. } => EventKind::Payment,
            EventData::EscrowPurchase { .. } => EventKind::EscrowPurchase,
            EventData::Deposit { .. } => EventKind::Deposit,
            EventData::Withdraw { .. } => EventKind::Withdraw,
        }
    }

    pub fn order_id(&self) -> Option<&str> {
        match self {
            EventData::Payment { order_id, .. } => Some(order_id),
            EventData::EscrowPurchase { order_id, .. } => order_id.as_deref(),
            _ => None,
        }
    }

    /// Core asset whose ownership this event changes.
    pub fn asset(&self) -> Option<&str> {
        match self {
            EventData::EscrowPurchase { asset, .. }
            | EventData::Deposit { asset, .. }
            | EventData::Withdraw { asset, .. } => Some(asset),
            EventData::Payment { .. } => None,
        }
    }

    /// The `data` object of the webhook body. u64 amounts are strings so JS
    /// consumers never lose precision.
    pub fn to_json(&self) -> Value {
        match self {
            EventData::Payment { order_id, payer, pay_to, lamports } => json!({
                "orderId": order_id, "payer": payer, "payTo": pay_to, "lamports": lamports.to_string(),
            }),
            EventData::EscrowPurchase { order_id, sale, event_id, asset, buyer, payout, price_lamports, .. } => json!({
                "orderId": order_id, "sale": sale, "eventIdHex": hex::encode(event_id), "asset": asset,
                "buyer": buyer, "payout": payout, "priceLamports": price_lamports.to_string(),
            }),
            EventData::Deposit { sale, asset, .. } | EventData::Withdraw { sale, asset, .. } => {
                json!({ "sale": sale, "asset": asset })
            }
        }
    }
}

/// One event produced by the decoder, positioned inside its transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedEvent {
    pub ix_index: u32,
    pub data: EventData,
}

pub fn event_id(signature: &str, ix_index: u32) -> String {
    format!("{signature}:{ix_index}")
}

/// Webhook id of the `reverted` event for `original_id`.
pub fn reverted_event_id(original_id: &str) -> String {
    format!("{original_id}:reverted")
}

/// Webhook body. Field order matches the contract.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebhookEnvelope<'a> {
    pub id: &'a str,
    pub kind: &'a str,
    pub slot: u64,
    pub signature: &'a str,
    pub commitment: &'a str,
    pub block_time: Option<i64>,
    pub data: &'a Value,
}

impl WebhookEnvelope<'_> {
    pub fn to_body(&self) -> String {
        serde_json::to_string(self).expect("envelope serializes")
    }
}

pub fn envelope_body(
    id: &str,
    kind: EventKind,
    slot: u64,
    signature: &str,
    commitment: Commitment,
    block_time: Option<i64>,
    data: &Value,
) -> String {
    WebhookEnvelope { id, kind: kind.as_str(), slot, signature, commitment: commitment.as_str(), block_time, data }
        .to_body()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payment_body_matches_contract() {
        let d =
            EventData::Payment { order_id: "cmd3".into(), payer: "P".into(), pay_to: "Q".into(), lamports: u64::MAX };
        let body = envelope_body("sig:1", d.kind(), 9, "sig", Commitment::Confirmed, Some(1_700_000_000), &d.to_json());
        assert_eq!(
            body,
            r#"{"id":"sig:1","kind":"payment","slot":9,"signature":"sig","commitment":"confirmed","blockTime":1700000000,"data":{"lamports":"18446744073709551615","orderId":"cmd3","payTo":"Q","payer":"P"}}"#
        );
    }

    #[test]
    fn escrow_and_reverted_shapes() {
        let d = EventData::EscrowPurchase {
            order_id: None,
            sale: "S".into(),
            event_id: [0xab; 32],
            asset: "A".into(),
            buyer: "B".into(),
            payout: "P".into(),
            price_lamports: 5,
            sold: 1,
        };
        let v = d.to_json();
        assert!(v["orderId"].is_null());
        assert_eq!(v["eventIdHex"], "ab".repeat(32));
        assert_eq!(v["priceLamports"], "5");
        assert_eq!(d.asset(), Some("A"));
        assert_eq!(reverted_event_id(&event_id("sig", 3)), "sig:3:reverted");
        let body =
            envelope_body("x", EventKind::Reverted, 1, "s", Commitment::Finalized, None, &json!({"originalId": "s:3"}));
        assert!(body.contains(r#""blockTime":null"#) && body.contains(r#""commitment":"finalized""#));
    }
}
