//! Decoder tests over `getTransaction(json, maxSupportedTransactionVersion=0)`
//! fixtures. `v0_lookup_table` and `failed_tx` were captured from a real
//! solana-test-validator 4.1.1; the escrow fixtures follow the same shape with
//! `Program data:` logs built from the documented layout.

use serde_json::{Value, json};
use timy_indexer::{
    DEFAULT_ESCROW_PROGRAM_ID,
    config::Commitment,
    decoder::{DecodeContext, decode_transaction},
    events::{EventData, envelope_body, event_id},
    tx::RpcTransaction,
};

fn raw(name: &str) -> Value {
    let path = format!("{}/tests/fixtures/{name}.json", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn fixture(name: &str) -> RpcTransaction {
    serde_json::from_value(raw(name)).unwrap()
}

fn decode(tx: &RpcTransaction) -> timy_indexer::decoder::DecodedTx {
    decode_transaction(tx, DecodeContext { escrow_program_id: DEFAULT_ESCROW_PROGRAM_ID })
}

#[test]
fn failed_transaction_emits_nothing() {
    let d = decode(&fixture("failed_tx"));
    assert!(d.failed);
    assert!(d.events.is_empty());
}

#[test]
fn failed_escrow_buy_emits_nothing_even_with_event_logs() {
    // A buy that logged `TicketPurchased` and then failed later in the tx
    // (e.g. a following instruction errored): the runtime rolled it back.
    let mut v = raw("escrow_buy");
    let err = json!({ "InstructionError": [1, { "Custom": 6002 }] });
    v["meta"]["err"] = err.clone();
    v["meta"]["status"] = json!({ "Err": err });
    let d = decode(&serde_json::from_value(v).unwrap());
    assert!(d.failed);
    assert!(d.events.is_empty() && d.review.is_none());
}

#[test]
fn v0_transaction_without_the_escrow_program_emits_nothing() {
    // ix0 ComputeBudget, ix1/ix2 System transfers (destinations from an ALT), ix3 Memo v1:
    // plain transfers are not sales, whatever their memo says.
    let d = decode(&fixture("v0_lookup_table"));
    assert!(!d.failed);
    assert!(d.events.is_empty() && d.warnings.is_empty() && d.review.is_none());
}

const BUYER: &str = "8PNeMNJQFFAU5phCnn12MVHk6sAorobNqatfvDvRpVkG";
const SALE: &str = "37jaqCEYykqjQ7ByCmsLdEfRJ8FDMFWN4BMrLB7RPTqt";
const ASSET: &str = "FNiKANejAn3VguZYF6vGtHiWXEYWsoMLEiGh1xr6sB6F";
const ESCROW_PAYOUT: &str = "KyUUPtSJDQzXmX1btkTCtJ5zE6KMscVRekKM8HzHQpG";
const EVENT_ID_HEX: &str = "5d17f54258a2ebcf11633fcc67427912676e3ffaa9af55d5e2cc3c0e4b19bdbc";

#[test]
fn escrow_buy_emits_one_purchase() {
    let tx = fixture("escrow_buy");
    let d = decode(&tx);
    assert!(d.warnings.is_empty(), "{:?}", d.warnings);
    assert_eq!(d.events.len(), 1);
    let ev = &d.events[0];
    assert_eq!(ev.ix_index, 1, "escrow ix follows a ComputeBudget ix");
    let EventData::EscrowPurchase { order_id, sale, event_id: eid, asset, buyer, payout, price_lamports, sold } =
        &ev.data
    else {
        panic!("expected escrow_purchase, got {:?}", ev.data)
    };
    assert_eq!(order_id.as_deref(), Some("cmd3k9x2q0006ab12cdef3456"));
    assert_eq!((sale.as_str(), asset.as_str(), buyer.as_str()), (SALE, ASSET, BUYER));
    assert_eq!(payout, ESCROW_PAYOUT);
    assert_eq!(hex::encode(eid), EVENT_ID_HEX);
    assert_eq!((*price_lamports, *sold), (250_000_000, 7));

    // Exact webhook body.
    let sig = tx.signature().unwrap();
    let body = envelope_body(
        &event_id(sig, ev.ix_index),
        ev.data.kind(),
        tx.slot,
        sig,
        Commitment::Confirmed,
        tx.block_time,
        &ev.data.to_json(),
    );
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        v,
        json!({
            "id": format!("{sig}:1"), "kind": "escrow_purchase", "slot": 4242, "signature": sig,
            "commitment": "confirmed", "blockTime": tx.block_time,
            "data": {
                "orderId": "cmd3k9x2q0006ab12cdef3456", "sale": SALE, "eventIdHex": EVENT_ID_HEX,
                "asset": ASSET, "buyer": BUYER, "payout": ESCROW_PAYOUT, "priceLamports": "250000000",
            }
        })
    );
}

#[test]
fn escrow_deposit_event() {
    let d = decode(&fixture("escrow_deposit"));
    assert_eq!(d.events.len(), 1);
    assert_eq!(d.events[0].ix_index, 0);
    assert_eq!(d.events[0].data, EventData::Deposit { sale: SALE.into(), asset: ASSET.into(), listed: 12 });
    assert_eq!(d.events[0].data.to_json(), json!({ "sale": SALE, "asset": ASSET }));
}

#[test]
fn escrow_events_from_another_program_are_ignored() {
    let d = decode_transaction(
        &fixture("escrow_buy"),
        DecodeContext { escrow_program_id: "11111111111111111111111111111111" },
    );
    assert!(d.events.is_empty());
}

#[test]
fn spoofed_discriminator_with_wrong_length_is_reported_not_emitted() {
    let mut v = raw("escrow_deposit");
    let logs = v["meta"]["logMessages"].as_array_mut().unwrap();
    let pos = logs.iter().position(|l| l.as_str().unwrap().starts_with("Program data: ")).unwrap();
    let line = logs[pos].as_str().unwrap().to_owned();
    let mut bytes = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, &line[14..]).unwrap();
    bytes.truncate(40);
    logs[pos] =
        format!("Program data: {}", base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &bytes)).into();
    let tx: RpcTransaction = serde_json::from_value(v).unwrap();
    let d = decode(&tx);
    assert!(d.events.is_empty());
    assert_eq!(d.warnings.len(), 1);
}
