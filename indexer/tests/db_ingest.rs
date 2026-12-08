//! DB-backed ingestion tests: exactly-once processing, cursor resume after a
//! crash, slot-monotonic ownership, finality/reverts.
//! Requires `TEST_DATABASE_URL`; `#[ignore]`d by default (`cargo test -- --include-ignored`).

mod common;

use std::sync::{Arc, atomic::Ordering};

use serde_json::Value;
use timy_indexer::{
    chain::SignatureStatus,
    decoder::escrow::encode,
    fake::{FakeChain, TxBuilder, random_pubkey},
    finalizer::Finalizer,
    ingest::WatchSets,
    store::{AssetBatch, AssetRow, CommitOutcome, WatchKind},
};
use tokio_util::sync::CancellationToken;

use common::{ESCROW, buy_builder, buy_tx, indexer};

async fn bodies(db: &common::TestDb) -> Vec<Value> {
    let rows: Vec<String> =
        sqlx::query_scalar("SELECT body FROM outbox ORDER BY created_at, id").fetch_all(db.store.pool()).await.unwrap();
    rows.iter().map(|b| serde_json::from_str(b).unwrap()).collect()
}

#[tokio::test]
#[ignore = "needs TEST_DATABASE_URL; run with --include-ignored"]
async fn reprocessing_is_idempotent() {
    let db = require_db!();
    let chain = Arc::new(FakeChain::new());
    let h = indexer(&db.store, chain.clone(), 1000);
    let (buyer, sale) = (random_pubkey(), random_pubkey());
    db.store.watch(&sale, WatchKind::Address).await.unwrap();

    let tx = buy_tx(100, &buyer, &sale, "order0001", 1_000);
    chain.push_tx(&tx);
    let cancel = CancellationToken::new();
    let s = h.indexer.poll_all(&cancel).await.unwrap();
    assert_eq!((s.new_transactions, s.events), (1, 1));
    assert_eq!(h.sync.synced_slot(), 100);

    let snapshot = || async {
        (
            db.count("SELECT count(*) FROM tx_seen").await,
            db.count("SELECT count(*) FROM chain_events").await,
            db.count("SELECT count(*) FROM outbox").await,
        )
    };
    assert_eq!(snapshot().await, (1, 1, 1));

    // 1) another round with nothing new
    let s = h.indexer.poll_all(&cancel).await.unwrap();
    assert_eq!(s.signatures, 0);
    // 2) cursor lost (e.g. restored backup): full re-scan re-sees the signature
    sqlx::query("UPDATE watched_addresses SET cursor_signature = NULL, cursor_slot = NULL")
        .execute(db.store.pool())
        .await
        .unwrap();
    let s = h.indexer.poll_all(&cancel).await.unwrap();
    assert_eq!((s.signatures, s.new_transactions), (1, 0));
    // 3) direct re-processing
    let sets = WatchSets::from_watched(&db.store.watched().await.unwrap());
    let outcome = h.indexer.process_signature(&sale, &tx.signature_info(), &sets).await.unwrap();
    assert_eq!(outcome, CommitOutcome::AlreadySeen);
    assert_eq!(snapshot().await, (1, 1, 1));
    // getTransaction was only needed the first time
    assert_eq!(chain.get_transaction_calls.load(Ordering::SeqCst), 1);
    // cursor restored
    let w = db.store.watched_one(&sale).await.unwrap().unwrap();
    assert_eq!(w.cursor_signature.as_deref(), Some(tx.signature.as_str()));

    let b = bodies(&db).await;
    assert_eq!(b[0]["id"], format!("{}:0", tx.signature));
    assert_eq!(b[0]["kind"], "escrow_purchase");
    assert_eq!(b[0]["data"]["priceLamports"], "1000");
    assert_eq!(b[0]["data"]["sale"], sale);
    assert_eq!(b[0]["data"]["orderId"], "order0001");
    assert_eq!(h.metrics.tx_processed.get(), 1);
    db.cleanup().await;
}

#[tokio::test]
#[ignore = "needs TEST_DATABASE_URL; run with --include-ignored"]
async fn same_signature_from_two_watched_addresses_is_emitted_once() {
    let db = require_db!();
    let chain = Arc::new(FakeChain::new());
    let h = indexer(&db.store, chain.clone(), 1000);
    let (buyer, sale_a, sale_b, payout, coll) =
        (random_pubkey(), random_pubkey(), random_pubkey(), random_pubkey(), random_pubkey());
    let (asset_a, asset_b) = (random_pubkey(), random_pubkey());
    db.store.watch(ESCROW, WatchKind::Program).await.unwrap();
    db.store.watch(&sale_a, WatchKind::Address).await.unwrap();
    db.store.watch(&sale_b, WatchKind::Address).await.unwrap();
    // One tx buying from two sales: seen via the program and both sale PDAs.
    let tx = TxBuilder::new(7, &buyer)
        .escrow_ix(
            ESCROW,
            &[&sale_a, &asset_a, &payout],
            &[&coll],
            &[encode::ticket_purchased(&sale_a, &[1; 32], &asset_a, &buyer, &payout, 5, "ord", 1)],
        )
        .escrow_ix(
            ESCROW,
            &[&sale_b, &asset_b, &payout],
            &[&coll],
            &[encode::ticket_purchased(&sale_b, &[2; 32], &asset_b, &buyer, &payout, 6, "ord", 1)],
        )
        .build();
    chain.push_tx(&tx);

    let s = h.indexer.poll_all(&CancellationToken::new()).await.unwrap();
    assert_eq!((s.signatures, s.new_transactions, s.events), (3, 1, 2));
    assert_eq!(db.count("SELECT count(*) FROM tx_seen").await, 1);
    // one purchase per escrow instruction, distinct ids, each POSTed once
    let b = bodies(&db).await;
    let ids: Vec<String> = b.iter().map(|b| b["id"].as_str().unwrap().to_owned()).collect();
    assert_eq!(ids, vec![format!("{}:0", tx.signature), format!("{}:1", tx.signature)]);
    assert_eq!((b[0]["data"]["sale"].as_str(), b[1]["data"]["sale"].as_str()), (Some(&*sale_a), Some(&*sale_b)));
    for a in [ESCROW, &sale_a, &sale_b] {
        assert_eq!(
            db.store.watched_one(a).await.unwrap().unwrap().cursor_signature.as_deref(),
            Some(tx.signature.as_str())
        );
    }
    db.cleanup().await;
}

#[tokio::test]
#[ignore = "needs TEST_DATABASE_URL; run with --include-ignored"]
async fn cursor_resumes_after_crash_without_loss_or_duplicates() {
    let db = require_db!();
    let chain = Arc::new(FakeChain::new());
    let (buyer, sale) = (random_pubkey(), random_pubkey());
    db.store.watch(&sale, WatchKind::Address).await.unwrap();

    // 25 buys; a failed tx in the middle (recorded, never emitted).
    let mut txs = Vec::new();
    for i in 0..25u64 {
        let b = buy_builder(1_000 + i, &buyer, &sale, &format!("order{i:04}"), 10 + i);
        let tx = if i == 5 { b.failed().build() } else { b.build() };
        chain.push_tx(&tx);
        txs.push(tx);
    }
    // Page size 4 → 7 pages: exercises before/until paging.
    let crash_at = 13;
    chain.fail_transaction(&txs[crash_at].signature, true);
    {
        let h = indexer(&db.store, chain.clone(), 4);
        let err = h.indexer.poll_all(&CancellationToken::new()).await.unwrap_err();
        assert!(format!("{err:#}").contains("injected"), "{err:#}");
        assert_eq!(h.sync.synced_slot(), 0, "an incomplete round must not mark progress");
        // The process "dies" here: the Indexer and its in-memory state are dropped.
    }
    assert_eq!(db.count("SELECT count(*) FROM tx_seen").await, crash_at as i64);
    let w = db.store.watched_one(&sale).await.unwrap().unwrap();
    assert_eq!(w.cursor_signature.as_deref(), Some(txs[crash_at - 1].signature.as_str()));
    assert_eq!(w.cursor_slot, Some(1_000 + crash_at as u64 - 1));

    // A tx that is confirmed but not yet served by getTransaction also stops
    // the batch at the right place (no skipping).
    chain.fail_transaction(&txs[crash_at].signature, false);
    chain.hide_transaction(&txs[crash_at + 2].signature, true);
    let calls_before = chain.get_transaction_calls.load(Ordering::SeqCst);
    {
        let h = indexer(&db.store, chain.clone(), 4);
        assert!(h.indexer.poll_all(&CancellationToken::new()).await.is_err());
    }
    assert_eq!(db.count("SELECT count(*) FROM tx_seen").await, crash_at as i64 + 2);
    // Only the not-yet-processed signatures were fetched again.
    assert_eq!(chain.get_transaction_calls.load(Ordering::SeqCst) - calls_before, 3);

    chain.hide_transaction(&txs[crash_at + 2].signature, false);
    let h = indexer(&db.store, chain.clone(), 4);
    h.indexer.poll_all(&CancellationToken::new()).await.unwrap();
    assert_eq!(h.sync.synced_slot(), 1_024);

    assert_eq!(db.count("SELECT count(*) FROM tx_seen").await, 25);
    assert_eq!(db.count("SELECT count(*) FROM tx_seen WHERE failed").await, 1);
    assert_eq!(db.count("SELECT count(*) FROM chain_events").await, 24);
    assert_eq!(db.count("SELECT count(DISTINCT id) FROM outbox").await, 24);
    let orders: Vec<String> =
        sqlx::query_scalar("SELECT order_id FROM chain_events ORDER BY slot").fetch_all(db.store.pool()).await.unwrap();
    let expected: Vec<String> = (0..25).filter(|i| *i != 5).map(|i| format!("order{i:04}")).collect();
    assert_eq!(orders, expected, "oldest-first, no gaps, no duplicates");
    let w = db.store.watched_one(&sale).await.unwrap().unwrap();
    assert_eq!(w.cursor_signature.as_deref(), Some(txs[24].signature.as_str()));
    db.cleanup().await;
}

#[tokio::test]
#[ignore = "needs TEST_DATABASE_URL; run with --include-ignored"]
async fn ownership_upserts_are_slot_monotonic() {
    let db = require_db!();
    let (asset, coll) = (random_pubkey(), random_pubkey());
    let (a, b, c) = (random_pubkey(), random_pubkey(), random_pubkey());
    let row = |owner: &str| AssetRow {
        id: asset.clone(),
        collection: Some(coll.clone()),
        owner: owner.into(),
        name: "T".into(),
        uri: "u".into(),
    };
    let apply = |slot, owner: &str| AssetBatch { slot, upserts: vec![row(owner)], burned: vec![] };
    let owner = || async { db.store.get_asset(&asset).await.unwrap().map(|x| (x.owner, x.slot)) };

    db.store.upsert_assets(&apply(100, &a)).await.unwrap();
    assert_eq!(owner().await, Some((a.clone(), 100)));
    db.store.upsert_assets(&apply(90, &b)).await.unwrap(); // stale read loses
    assert_eq!(owner().await, Some((a.clone(), 100)));
    db.store.upsert_assets(&apply(100, &c)).await.unwrap(); // same slot: later write wins
    assert_eq!(owner().await, Some((c.clone(), 100)));
    db.store.upsert_assets(&apply(120, &b)).await.unwrap();
    assert_eq!(owner().await, Some((b.clone(), 120)));
    // duplicate ids inside one batch must not break the upsert
    let dup = AssetBatch { slot: 130, upserts: vec![row(&a), row(&a)], burned: vec![] };
    db.store.upsert_assets(&dup).await.unwrap();
    assert_eq!(owner().await, Some((a.clone(), 130)));
    // burn at 140, then a stale 135 read cannot resurrect it
    db.store.upsert_assets(&AssetBatch { slot: 140, upserts: vec![], burned: vec![asset.clone()] }).await.unwrap();
    assert_eq!(owner().await, None);
    db.store.upsert_assets(&apply(135, &c)).await.unwrap();
    assert_eq!(owner().await, None);

    assert_eq!(db.store.assets_by_owner(&a, None).await.unwrap().len(), 0);
    db.cleanup().await;
}

#[tokio::test]
#[ignore = "needs TEST_DATABASE_URL; run with --include-ignored"]
async fn escrow_flow_updates_ownership_from_chain_state() {
    let db = require_db!();
    let chain = Arc::new(FakeChain::new());
    let h = indexer(&db.store, chain.clone(), 1000);
    let (host, buyer, sale, coll, asset, payout) =
        (random_pubkey(), random_pubkey(), random_pubkey(), random_pubkey(), random_pubkey(), random_pubkey());
    let other_asset = random_pubkey();
    db.store.watch(ESCROW, WatchKind::Program).await.unwrap();
    db.store.watch(&coll, WatchKind::Collection).await.unwrap();

    // Initial state: both assets owned by the host → snapshot.
    chain.set_slot(50);
    chain.set_core_asset(&asset, &host, &coll, "Ticket 1");
    chain.set_core_asset(&other_asset, &host, &coll, "Ticket 2");
    chain.set_core_asset(&random_pubkey(), &host, &random_pubkey(), "foreign collection");
    assert_eq!(h.indexer.snapshot_collection(&coll).await.unwrap(), 2);
    assert_eq!(db.store.assets_by_collection(&coll, Some(&host)).await.unwrap().len(), 2);

    // deposit: asset → sale PDA
    chain.set_core_asset(&asset, &sale, &coll, "Ticket 1");
    let dep = TxBuilder::new(60, &host)
        .escrow_ix(ESCROW, &[&sale, &asset], &[&coll], &[encode::ticket_deposited(&sale, &asset, 1)])
        .build();
    chain.push_tx(&dep);
    h.indexer.poll_all(&CancellationToken::new()).await.unwrap();
    assert_eq!(db.store.get_asset(&asset).await.unwrap().unwrap().owner, sale);

    // buy: asset → buyer, at slot 70
    chain.set_core_asset(&asset, &buyer, &coll, "Ticket 1");
    let event_id = [7u8; 32];
    let buy = TxBuilder::new(70, &buyer)
        .escrow_ix(
            ESCROW,
            &[&sale, &asset, &payout],
            &[&coll],
            &[encode::ticket_purchased(&sale, &event_id, &asset, &buyer, &payout, 42, "cmorder42", 1)],
        )
        .build();
    chain.push_tx(&buy);
    h.indexer.poll_all(&CancellationToken::new()).await.unwrap();

    let a = db.store.get_asset(&asset).await.unwrap().unwrap();
    assert_eq!((a.owner.as_str(), a.collection.as_deref(), a.slot), (buyer.as_str(), Some(coll.as_str()), 70));
    assert_eq!(a.standard, "core");
    let mine = db.store.assets_by_owner(&buyer, Some(&coll)).await.unwrap();
    assert_eq!(mine.iter().map(|x| x.id.as_str()).collect::<Vec<_>>(), vec![asset.as_str()]);
    // the other asset was untouched
    assert_eq!(db.store.get_asset(&other_asset).await.unwrap().unwrap().owner, host);

    // A late snapshot that read older state at slot 65 must not roll back.
    chain.set_core_asset(&asset, &sale, &coll, "Ticket 1");
    chain.set_slot(65);
    h.indexer.snapshot_collection(&coll).await.unwrap();
    assert_eq!(db.store.get_asset(&asset).await.unwrap().unwrap().owner, buyer);

    let events = db.store.events_by_order("cmorder42").await.unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].kind, "escrow_purchase");
    assert_eq!(events[0].data["priceLamports"], "42");
    assert_eq!(events[0].data["eventIdHex"], hex::encode(event_id));
    assert!(!events[0].reverted);
    db.cleanup().await;
}

#[tokio::test]
#[ignore = "needs TEST_DATABASE_URL; run with --include-ignored"]
async fn finalizer_promotes_and_reverts() {
    let db = require_db!();
    let chain = Arc::new(FakeChain::new());
    let h = indexer(&db.store, chain.clone(), 1000);
    let (buyer, sale) = (random_pubkey(), random_pubkey());
    db.store.watch(&sale, WatchKind::Address).await.unwrap();

    let keep = buy_tx(1_000, &buyer, &sale, "keep", 1);
    let dropped = buy_tx(1_001, &buyer, &sale, "dropped", 2);
    let young = buy_tx(1_100, &buyer, &sale, "young", 3);
    for t in [&keep, &dropped, &young] {
        chain.push_tx(t);
    }
    h.indexer.poll_all(&CancellationToken::new()).await.unwrap();
    assert_eq!(db.count("SELECT count(*) FROM chain_events WHERE commitment = 'confirmed'").await, 3);

    // The server already received every original webhook.
    sqlx::query("UPDATE outbox SET delivered_at = now()").execute(db.store.pool()).await.unwrap();

    let fin = Finalizer::new(chain.clone(), db.store.clone(), h.indexer.clone(), h.sync.clone());
    chain.set_status(
        &keep.signature,
        Some(SignatureStatus { slot: 1_000, err: None, confirmation_status: Some("finalized".into()) }),
    );
    chain.drop_tx(&dropped.signature); // gone for good: no status, no tx, blockhash expired
    chain.drop_tx(&young.signature); // too young to judge (≤ 150 slots)
    chain.set_slot(1_200); // dropped: 199 slots old (> 150) ; young: 100 (≤ 150)
    let s = fin.run_once().await.unwrap();
    assert_eq!((s.checked, s.finalized, s.reverted), (3, 1, 1));

    let status = |sig: String| {
        let pool = db.store.pool().clone();
        async move {
            sqlx::query_as::<_, (String, bool)>("SELECT commitment, reverted FROM tx_seen WHERE signature = $1")
                .bind(sig)
                .fetch_one(&pool)
                .await
                .unwrap()
        }
    };
    assert_eq!(status(keep.signature.clone()).await, ("finalized".into(), false));
    assert_eq!(status(dropped.signature.clone()).await, ("confirmed".into(), true));
    assert_eq!(status(young.signature.clone()).await, ("confirmed".into(), false));
    let ev = db.store.events_by_order("keep").await.unwrap();
    assert_eq!(ev[0].commitment, "finalized");
    let ev = db.store.events_by_order("dropped").await.unwrap();
    assert!(ev[0].reverted);

    let b = bodies(&db).await;
    let rev: Vec<&Value> = b.iter().filter(|b| b["kind"] == "reverted").collect();
    assert_eq!(rev.len(), 1);
    let original = format!("{}:0", dropped.signature);
    assert_eq!(rev[0]["id"], format!("{original}:reverted"));
    assert_eq!(rev[0]["data"]["originalId"], original);
    assert_eq!(rev[0]["signature"], dropped.signature);

    // Idempotent: a second round reverts nothing new.
    let s = fin.run_once().await.unwrap();
    assert_eq!((s.checked, s.reverted), (1, 0));
    assert_eq!(db.count("SELECT count(*) FROM outbox WHERE kind = 'reverted'").await, 1);
    db.cleanup().await;
}

#[tokio::test]
#[ignore = "needs TEST_DATABASE_URL; run with --include-ignored"]
async fn revert_rewinds_cursor_to_newest_surviving_signature() {
    let db = require_db!();
    let chain = Arc::new(FakeChain::new());
    let h = indexer(&db.store, chain.clone(), 1000);
    let (buyer, sale) = (random_pubkey(), random_pubkey());
    db.store.watch(&sale, WatchKind::Address).await.unwrap();
    let first = buy_tx(10, &buyer, &sale, "o1", 1);
    let last = buy_tx(11, &buyer, &sale, "o2", 1);
    chain.push_tx(&first);
    chain.push_tx(&last);
    h.indexer.poll_all(&CancellationToken::new()).await.unwrap();
    assert_eq!(
        db.store.watched_one(&sale).await.unwrap().unwrap().cursor_signature.as_deref(),
        Some(last.signature.as_str())
    );

    db.store.revert_signature(&last.signature).await.unwrap();
    let w = db.store.watched_one(&sale).await.unwrap().unwrap();
    assert_eq!((w.cursor_signature.as_deref(), w.cursor_slot), (Some(first.signature.as_str()), Some(10)));
    db.cleanup().await;
}
