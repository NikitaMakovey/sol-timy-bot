//! Decoder tests over `getTransaction(json, maxSupportedTransactionVersion=0)`
//! fixtures. The memo/system fixtures were captured from a real
//! solana-test-validator 4.1.1 (web3.js-built txs); the escrow fixtures follow
//! the same shape with `Program data:` logs built from the documented layout.

use std::collections::HashSet;

use serde_json::{Value, json};
use timy_indexer::{
    DEFAULT_ESCROW_PROGRAM_ID,
    config::Commitment,
    decoder::{DecodeContext, decode_transaction},
    events::{EventData, envelope_body, event_id},
    tx::RpcTransaction,
};

const PAYER: &str = "EHmXTmLntjssHLpMRN8n3aRbUkKArHLM3Sqp78ehHUAQ";
const PAYOUT: &str = "FzwgBRMQddwh9WZQ6ssL1taDpgeD1WosQ16JUfz1gSRX";
const OTHER: &str = "BwS57KXpbUPLc71JS5EAhB4kmJ1nMyyxFNnrbNjhJyKA";
const V0_PAYER: &str = "FF8MRfzDQg4NJSQKfgypecvFCE3vw6BYNiti92jxKqYZ";
const V0_PAYOUT: &str = "3j58uM648AgXfvHUndtn7XXG7JiEG9MqfRqt2dUTeQiy";

fn raw(name: &str) -> Value {
    let path = format!("{}/tests/fixtures/{name}.json", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn fixture(name: &str) -> RpcTransaction {
    serde_json::from_value(raw(name)).unwrap()
}

fn payouts(list: &[&str]) -> HashSet<String> {
    list.iter().map(|s| s.to_string()).collect()
}

fn decode(tx: &RpcTransaction, watched: &[&str]) -> timy_indexer::decoder::DecodedTx {
    let p = payouts(watched);
    decode_transaction(tx, DecodeContext { escrow_program_id: DEFAULT_ESCROW_PROGRAM_ID, payout_wallets: &p })
}

fn payment(order: &str, payer: &str, pay_to: &str, lamports: u64) -> EventData {
    EventData::Payment { order_id: order.into(), payer: payer.into(), pay_to: pay_to.into(), lamports }
}

#[test]
fn legacy_memo_payment() {
    let d = decode(&fixture("memo_payment_legacy"), &[PAYOUT]);
    assert!(!d.failed && d.warnings.is_empty());
    assert_eq!(d.events.len(), 1);
    assert_eq!(d.events[0].ix_index, 0, "index of the first transfer to the payout");
    assert_eq!(d.events[0].data, payment("cmd3k9x2q0001ab12cdef3456", PAYER, PAYOUT, 500_000_000));
}

#[test]
fn payment_to_unwatched_wallet_is_ignored() {
    let d = decode(&fixture("memo_payment_legacy"), &[OTHER]);
    assert!(d.events.is_empty());
}

#[test]
fn wallet_banner_memo_does_not_hide_order_memo() {
    // ix0: memo "Sent via Solflare", ix1: transfer, ix2: memo <order id>
    let d = decode(&fixture("two_memos"), &[PAYOUT]);
    assert!(d.warnings.is_empty(), "{:?}", d.warnings);
    assert_eq!(d.events.len(), 1);
    assert_eq!(d.events[0].ix_index, 1);
    assert_eq!(d.events[0].data, payment("cmd3k9x2q0002ab12cdef3456", PAYER, PAYOUT, 250_000_000));
}

#[test]
fn two_distinct_order_memos_are_ambiguous() {
    let mut v = raw("two_memos");
    v["transaction"]["message"]["instructions"][0]["data"] =
        bs58::encode(b"cmd3k9x2q9999ab12cdef3456").into_string().into();
    let tx: RpcTransaction = serde_json::from_value(v).unwrap();
    let d = decode(&tx, &[PAYOUT]);
    assert!(d.events.is_empty());
    assert_eq!(d.warnings.len(), 1);
    assert!(d.warnings[0].contains("ambiguous"), "{}", d.warnings[0]);
}

#[test]
fn duplicate_identical_order_memos_are_fine() {
    let mut v = raw("two_memos");
    let order_memo = v["transaction"]["message"]["instructions"][2]["data"].clone();
    v["transaction"]["message"]["instructions"][0]["data"] = order_memo;
    let tx: RpcTransaction = serde_json::from_value(v).unwrap();
    let d = decode(&tx, &[PAYOUT]);
    assert_eq!(d.events.len(), 1);
}

#[test]
fn underpayment_split_across_two_transfers_is_summed() {
    // 200_000_000 + 150_000_000 to PAYOUT (ix0, ix3), 1_000_000 to OTHER (ix1).
    let tx = fixture("underpaid_split");
    let d = decode(&tx, &[PAYOUT]);
    assert_eq!(d.events.len(), 1);
    assert_eq!(d.events[0].ix_index, 0);
    assert_eq!(d.events[0].data, payment("cmd3k9x2q0003ab12cdef3456", PAYER, PAYOUT, 350_000_000));

    // Both wallets watched: one event per payout with distinct ix indexes.
    let d = decode(&tx, &[PAYOUT, OTHER]);
    let got: Vec<(u32, EventData)> = d.events.into_iter().map(|e| (e.ix_index, e.data)).collect();
    assert_eq!(
        got,
        vec![
            (0, payment("cmd3k9x2q0003ab12cdef3456", PAYER, PAYOUT, 350_000_000)),
            (1, payment("cmd3k9x2q0003ab12cdef3456", PAYER, OTHER, 1_000_000)),
        ]
    );
}

#[test]
fn failed_transaction_emits_nothing() {
    let d = decode(&fixture("failed_payment"), &[PAYOUT]);
    assert!(d.failed);
    assert!(d.events.is_empty());
}

#[test]
fn v0_transaction_with_lookup_table_payout_and_memo_v1() {
    // ix0 ComputeBudget, ix1 transfer → payout (from ALT), ix2 transfer → other (ALT), ix3 Memo v1
    let tx = fixture("v0_payment_lookup");
    let d = decode(&tx, &[V0_PAYOUT]);
    assert_eq!(d.events.len(), 1);
    assert_eq!(d.events[0].ix_index, 1);
    assert_eq!(d.events[0].data, payment("cmd3k9x2q0005ab12cdef3456", V0_PAYER, V0_PAYOUT, 300_000_000));
}

const BUYER: &str = "8PNeMNJQFFAU5phCnn12MVHk6sAorobNqatfvDvRpVkG";
const SALE: &str = "37jaqCEYykqjQ7ByCmsLdEfRJ8FDMFWN4BMrLB7RPTqt";
const ASSET: &str = "FNiKANejAn3VguZYF6vGtHiWXEYWsoMLEiGh1xr6sB6F";
const ESCROW_PAYOUT: &str = "KyUUPtSJDQzXmX1btkTCtJ5zE6KMscVRekKM8HzHQpG";
const EVENT_ID_HEX: &str = "5d17f54258a2ebcf11633fcc67427912676e3ffaa9af55d5e2cc3c0e4b19bdbc";

#[test]
fn escrow_buy_emits_purchase_and_no_payment() {
    let tx = fixture("escrow_buy");
    // Even with the payout watched, the price transfer is an inner (CPI)
    // instruction without a memo: it must not double-count as a memo payment.
    let d = decode(&tx, &[ESCROW_PAYOUT]);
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
    let d = decode(&fixture("escrow_deposit"), &[]);
    assert_eq!(d.events.len(), 1);
    assert_eq!(d.events[0].ix_index, 0);
    assert_eq!(d.events[0].data, EventData::Deposit { sale: SALE.into(), asset: ASSET.into(), listed: 12 });
    assert_eq!(d.events[0].data.to_json(), json!({ "sale": SALE, "asset": ASSET }));
}

#[test]
fn escrow_events_from_another_program_are_ignored() {
    let p = payouts(&[]);
    let d = decode_transaction(
        &fixture("escrow_buy"),
        DecodeContext { escrow_program_id: "11111111111111111111111111111111", payout_wallets: &p },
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
    let d = decode(&tx, &[]);
    assert!(d.events.is_empty());
    assert_eq!(d.warnings.len(), 1);
}
