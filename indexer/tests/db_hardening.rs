//! Regression tests for ingestion/finality hardening: instruction-index
//! attribution with precompiles, poison inputs (NUL order refs, constraint
//! violations), truncated escrow logs, slot-pinned ownership reads, revert vs.
//! undelivered webhooks, safe drop detection, finalizer throughput and
//! re-landing after a revert.
//! Requires `TEST_DATABASE_URL`; `#[ignore]`d by default (`cargo test -- --include-ignored`).

mod common;

use std::{
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use axum::{
    body::Body,
    http::{Request, StatusCode, header},
};
use http_body_util::BodyExt;
use serde_json::Value;
use timy_indexer::{
    PRECOMPILE_PROGRAM_IDS,
    api::{ApiState, router},
    backoff::Backoff,
    chain::SignatureStatus,
    decoder::escrow::encode,
    fake::{BuiltTx, FakeChain, TxBuilder, random_pubkey},
    finalizer::Finalizer,
    metrics::Metrics,
    outbox::{Dispatcher, DispatcherConfig},
    store::WatchKind,
};
use tokio::sync::{Notify, mpsc};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use common::{ESCROW, SECRET, Sink, buy_builder, buy_tx, indexer, start_sink};

fn dispatcher(db: &common::TestDb, url: &str) -> Dispatcher {
    let mut cfg = DispatcherConfig::new(url, SECRET);
    cfg.batch_size = 10;
    cfg.concurrency = 4;
    cfg.backoff = Backoff { base: Duration::from_millis(300), max: Duration::from_secs(5) };
    cfg.request_timeout = Duration::from_secs(5);
    Dispatcher::new(db.store.pool().clone(), cfg, Metrics::new(), Arc::new(Notify::new())).unwrap()
}

async fn scalar<T>(db: &common::TestDb, sql: &'static str, sig: &str) -> T
where
    T: for<'r> sqlx::Decode<'r, sqlx::Postgres> + sqlx::Type<sqlx::Postgres> + Send + Unpin,
{
    sqlx::query_scalar(sql).bind(sig).fetch_one(db.store.pool()).await.unwrap()
}

async fn event_ids(db: &common::TestDb, sig: &str) -> Vec<(i32, String)> {
    sqlx::query_as("SELECT ix_index, kind FROM chain_events WHERE signature = $1 ORDER BY ix_index")
        .bind(sig)
        .fetch_all(db.store.pool())
        .await
        .unwrap()
}

fn metric(metrics: &Metrics, line_prefix: &str) -> Option<f64> {
    metrics.render().lines().find_map(|l| l.strip_prefix(line_prefix)?.trim().parse().ok())
}

// ------------------------------------------------------------ decoding

#[tokio::test]
#[ignore = "needs TEST_DATABASE_URL; run with --include-ignored"]
async fn precompile_before_escrow_ix_keeps_the_real_instruction_index() {
    let db = require_db!();
    let chain = Arc::new(FakeChain::new());
    let h = indexer(&db.store, chain.clone(), 1000);
    let (buyer, payout, sale, asset, coll) =
        (random_pubkey(), random_pubkey(), random_pubkey(), random_pubkey(), random_pubkey());
    let (asset2, tip) = (random_pubkey(), random_pubkey());
    db.store.watch(ESCROW, WatchKind::Program).await.unwrap();

    // [ed25519 precompile, transfer, escrow buy, transfer, escrow buy]: the
    // precompile logs no `invoke [1]` frame, so naive frame counting would
    // attribute the buys to ix 1 and 2 instead of their real indexes 2 and 4.
    let buy = |asset: &str, order: &str| encode::ticket_purchased(&sale, &[1; 32], asset, &buyer, &payout, 5, order, 1);
    let tx = TxBuilder::new(10, &buyer)
        .precompile(PRECOMPILE_PROGRAM_IDS[0])
        .transfer(&buyer, &tip, 5)
        .escrow_ix(ESCROW, &[&sale, &asset, &payout], &[&coll], &[buy(&asset, "cmorder1")])
        .transfer(&buyer, &tip, 5)
        .escrow_ix(ESCROW, &[&sale, &asset2, &payout], &[&coll], &[buy(&asset2, "cmorder2")])
        .build();
    chain.push_tx(&tx);
    let later = buy_tx(11, &buyer, &sale, "after", 1);
    chain.push_tx(&later);

    h.indexer.poll_all(&CancellationToken::new()).await.expect("no stall");
    assert_eq!(
        event_ids(&db, &tx.signature).await,
        vec![(2, "escrow_purchase".to_owned()), (4, "escrow_purchase".to_owned())],
        "ix_index = real message index of each escrow ix"
    );
    let order: Option<String> =
        scalar(&db, "SELECT order_id FROM chain_events WHERE id = $1", &format!("{}:4", tx.signature)).await;
    assert_eq!(order.as_deref(), Some("cmorder2"));
    assert_eq!(event_ids(&db, &later.signature).await.len(), 1, "ingestion continues past it");
    db.cleanup().await;
}

#[tokio::test]
#[ignore = "needs TEST_DATABASE_URL; run with --include-ignored"]
async fn nul_byte_order_ref_is_ingested_without_an_order_id() {
    let db = require_db!();
    let chain = Arc::new(FakeChain::new());
    let h = indexer(&db.store, chain.clone(), 1000);
    let (buyer, payout, sale, asset, coll) =
        (random_pubkey(), random_pubkey(), random_pubkey(), random_pubkey(), random_pubkey());
    db.store.watch(ESCROW, WatchKind::Program).await.unwrap();
    let tx = TxBuilder::new(10, &buyer)
        .escrow_ix(
            ESCROW,
            &[&sale, &asset, &payout],
            &[&coll],
            &[encode::ticket_purchased(&sale, &[1; 32], &asset, &buyer, &payout, 5, "a\0b", 1)],
        )
        .build();
    chain.push_tx(&tx);
    h.indexer.poll_all(&CancellationToken::new()).await.expect("NUL must not poison the commit");

    let (order_id, data): (Option<String>, Value) =
        sqlx::query_as("SELECT order_id, data FROM chain_events WHERE signature = $1")
            .bind(&tx.signature)
            .fetch_one(db.store.pool())
            .await
            .unwrap();
    assert_eq!(order_id, None);
    assert!(data["orderId"].is_null());
    assert_eq!(data["asset"], asset);
    let w = db.store.watched_one(ESCROW).await.unwrap().unwrap();
    assert_eq!(w.cursor_signature.as_deref(), Some(tx.signature.as_str()));
    db.cleanup().await;
}

#[tokio::test]
#[ignore = "needs TEST_DATABASE_URL; run with --include-ignored"]
async fn deterministic_commit_failure_is_dead_lettered_and_ingestion_continues() {
    let db = require_db!();
    let chain = Arc::new(FakeChain::new());
    let h = indexer(&db.store, chain.clone(), 1000);
    let (buyer, sale) = (random_pubkey(), random_pubkey());
    db.store.watch(&sale, WatchKind::Address).await.unwrap();
    let poisoned = buy_tx(10, &buyer, &sale, "o1", 1);
    let next = buy_tx(11, &buyer, &sale, "o2", 1);
    chain.push_tx(&poisoned);
    chain.push_tx(&next);
    // Any deterministic integrity violation (here: an outbox id collision).
    sqlx::query("INSERT INTO outbox (id, event_id, kind, body) VALUES ($1, $1, 'escrow_purchase', '{}')")
        .bind(format!("{}:0", poisoned.signature))
        .execute(db.store.pool())
        .await
        .unwrap();

    h.indexer.poll_all(&CancellationToken::new()).await.expect("dead-lettered, not stalled");
    let review: Option<String> =
        scalar(&db, "SELECT review FROM tx_seen WHERE signature = $1", &poisoned.signature).await;
    let review = review.expect("dead-letter marker");
    assert!(review.starts_with("dead_letter: SQLSTATE 23505"), "{review}");
    assert!(event_ids(&db, &poisoned.signature).await.is_empty(), "no partial effects");
    assert_eq!(event_ids(&db, &next.signature).await.len(), 1);
    let w = db.store.watched_one(&sale).await.unwrap().unwrap();
    assert_eq!(w.cursor_signature.as_deref(), Some(next.signature.as_str()));
    assert_eq!(metric(&h.metrics, r#"indexer_tx_review_total{reason="dead_letter"}"#), Some(1.0));
    let listed = db.store.needs_review(10).await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].signature, poisoned.signature);
    db.cleanup().await;
}

#[tokio::test]
#[ignore = "needs TEST_DATABASE_URL; run with --include-ignored"]
async fn truncated_escrow_logs_are_flagged_for_review_not_silently_dropped() {
    let db = require_db!();
    let chain = Arc::new(FakeChain::new());
    let h = indexer(&db.store, chain.clone(), 1000);
    let (buyer, payout, sale, asset, coll) =
        (random_pubkey(), random_pubkey(), random_pubkey(), random_pubkey(), random_pubkey());
    db.store.watch(ESCROW, WatchKind::Program).await.unwrap();
    db.store.watch(&sale, WatchKind::Address).await.unwrap();

    // Escrow buy whose `Program data:` line was cut off by the log limit.
    let escrow = TxBuilder::new(10, &buyer)
        .escrow_ix(
            ESCROW,
            &[&sale, &asset, &payout],
            &[&coll],
            &[encode::ticket_purchased(&sale, &[1; 32], &asset, &buyer, &payout, 5, "cmorder", 1)],
        )
        .truncate_logs(3)
        .build();
    // Truncated logs on a tx that never invokes the escrow program (it only
    // touches the watched sale PDA, e.g. a rent top-up): nothing can be lost,
    // so no review is needed.
    let other = TxBuilder::new(11, &buyer).transfer(&buyer, &sale, 7).truncate_logs(1).build();
    chain.push_tx(&escrow);
    chain.push_tx(&other);
    h.indexer.poll_all(&CancellationToken::new()).await.unwrap();

    let review: Option<String> =
        scalar(&db, "SELECT review FROM tx_seen WHERE signature = $1", &escrow.signature).await;
    assert_eq!(review.as_deref(), Some("log_truncated"));
    assert!(event_ids(&db, &escrow.signature).await.is_empty());
    let review: Option<String> = scalar(&db, "SELECT review FROM tx_seen WHERE signature = $1", &other.signature).await;
    assert_eq!(review, None);
    assert!(event_ids(&db, &other.signature).await.is_empty());
    assert_eq!(metric(&h.metrics, r#"indexer_tx_review_total{reason="log_truncated"}"#), Some(1.0));
    db.cleanup().await;
}

// ------------------------------------------------------------ ownership

#[tokio::test]
#[ignore = "needs TEST_DATABASE_URL; run with --include-ignored"]
async fn ownership_read_is_pinned_to_the_tx_slot() {
    let db = require_db!();
    let chain = Arc::new(FakeChain::new());
    let h = indexer(&db.store, chain.clone(), 1000);
    let (host, buyer, sale, coll, asset, payout) =
        (random_pubkey(), random_pubkey(), random_pubkey(), random_pubkey(), random_pubkey(), random_pubkey());
    db.store.watch(ESCROW, WatchKind::Program).await.unwrap();
    db.store.watch(&coll, WatchKind::Collection).await.unwrap();
    chain.set_slot(50);
    chain.set_core_asset(&asset, &sale, &coll, "T");
    h.indexer.snapshot_collection(&coll).await.unwrap();

    chain.set_core_asset(&asset, &buyer, &coll, "T");
    let buy = TxBuilder::new(70, &buyer)
        .escrow_ix(
            ESCROW,
            &[&sale, &asset, &payout],
            &[&coll],
            &[encode::ticket_purchased(&sale, &[1; 32], &asset, &buyer, &payout, 5, "cmorder", 1)],
        )
        .build();
    chain.push_tx(&buy);

    // The load-balanced RPC answers account reads from a node still at 65.
    chain.set_accounts_slot(Some(65));
    assert!(h.indexer.poll_all(&CancellationToken::new()).await.is_err(), "lagging read is an error");
    assert!(!db.store.is_seen(&buy.signature).await.unwrap(), "nothing committed: retried next round");
    assert_eq!(db.store.get_asset(&asset).await.unwrap().unwrap().owner, sale);

    chain.set_accounts_slot(None);
    h.indexer.poll_all(&CancellationToken::new()).await.unwrap();
    let a = db.store.get_asset(&asset).await.unwrap().unwrap();
    assert_eq!((a.owner.as_str(), a.slot), (buyer.as_str(), 70));
    let _ = host;
    db.cleanup().await;
}

#[tokio::test]
#[ignore = "needs TEST_DATABASE_URL; run with --include-ignored"]
async fn collection_status_and_review_endpoints() {
    let db = require_db!();
    let chain = Arc::new(FakeChain::new());
    let h = indexer(&db.store, chain.clone(), 1000);
    let (tx, _rx) = mpsc::channel(16);
    let app = router(ApiState {
        store: db.store.clone(),
        metrics: Metrics::new(),
        sync: h.sync.clone(),
        api_token: Arc::from("tok"),
        commands: tx,
        watch_changed: Arc::new(Notify::new()),
    });
    let call = |req: Request<Body>| {
        let app = app.clone();
        async move {
            let res = app.oneshot(req).await.unwrap();
            let status = res.status();
            let b = res.into_body().collect().await.unwrap().to_bytes();
            (status, serde_json::from_slice::<Value>(&b).unwrap())
        }
    };
    let coll = random_pubkey();
    let get = |uri: String| Request::get(uri).body(Body::empty()).unwrap();

    let (s, v) = call(get(format!("/v1/collections/{coll}"))).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v, serde_json::json!({ "collection": coll, "watched": false, "snapshotSlot": null }));

    db.store.watch(&coll, WatchKind::Collection).await.unwrap();
    let (_, v) = call(get(format!("/v1/collections/{coll}"))).await;
    assert_eq!((v["watched"].clone(), v["snapshotSlot"].clone()), (Value::Bool(true), Value::Null));

    chain.set_slot(77);
    h.indexer.snapshot_collection(&coll).await.unwrap();
    let (_, v) = call(get(format!("/v1/collections/{coll}"))).await;
    assert_eq!(v["snapshotSlot"], 77);
    let (s, _) = call(get("/v1/collections/not-a-key".into())).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    let (s, _) = call(get("/v1/review".into())).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let req = Request::get("/v1/review").header(header::AUTHORIZATION, "Bearer tok").body(Body::empty()).unwrap();
    let (s, v) = call(req).await;
    assert_eq!((s, v["items"].as_array().map(Vec::len)), (StatusCode::OK, Some(0)));
    db.cleanup().await;
}

// ------------------------------------------------------- revert vs. outbox

#[tokio::test]
#[ignore = "needs TEST_DATABASE_URL; run with --include-ignored"]
async fn revert_cancels_an_undelivered_original_which_is_then_never_delivered() {
    let db = require_db!();
    let chain = Arc::new(FakeChain::new());
    let h = indexer(&db.store, chain.clone(), 1000);
    let (buyer, sale) = (random_pubkey(), random_pubkey());
    db.store.watch(&sale, WatchKind::Address).await.unwrap();
    let buy = buy_tx(1_000, &buyer, &sale, "o1", 5);
    chain.push_tx(&buy);
    h.indexer.poll_all(&CancellationToken::new()).await.unwrap();

    // Server down: the original backs off.
    let sink = Arc::new(Sink::default());
    sink.fail_first.store(1, Ordering::SeqCst);
    let d = dispatcher(&db, &start_sink(sink.clone()).await);
    assert_eq!(d.run_once().await.unwrap().failed, 1);

    // Meanwhile the tx is dropped by the cluster and reverted.
    chain.drop_tx(&buy.signature);
    chain.set_slot(1_200);
    let fin = Finalizer::new(chain.clone(), db.store.clone(), h.indexer.clone(), h.sync.clone());
    assert_eq!(fin.run_once().await.unwrap().reverted, 1);
    let original = format!("{}:0", buy.signature);
    let cancelled: bool =
        scalar(&db, "SELECT cancelled_at IS NOT NULL AND delivered_at IS NULL FROM outbox WHERE id = $1", &original)
            .await;
    assert!(cancelled);
    assert_eq!(db.count("SELECT count(*) FROM outbox WHERE kind = 'reverted'").await, 0, "nothing to take back");

    // After the backoff elapses nothing is delivered: no purchase, no reverted.
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(d.run_once().await.unwrap().claimed, 0);
    assert!(sink.ids().is_empty());
    db.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs TEST_DATABASE_URL; run with --include-ignored"]
async fn revert_waits_for_an_in_flight_delivery_then_sends_the_notice_after_it() {
    let db = require_db!();
    let chain = Arc::new(FakeChain::new());
    let h = indexer(&db.store, chain.clone(), 1000);
    let (buyer, sale) = (random_pubkey(), random_pubkey());
    db.store.watch(&sale, WatchKind::Address).await.unwrap();
    let buy = buy_tx(1_000, &buyer, &sale, "o1", 5);
    chain.push_tx(&buy);
    h.indexer.poll_all(&CancellationToken::new()).await.unwrap();

    let sink = Arc::new(Sink::default());
    sink.delay_ms.store(600, Ordering::SeqCst);
    let d = Arc::new(dispatcher(&db, &start_sink(sink.clone()).await));
    let first = tokio::spawn({
        let d = d.clone();
        async move { d.run_once().await.unwrap() }
    });
    // Let the dispatcher claim the row and start the (slow) POST.
    while sink.requests.load(Ordering::SeqCst) == 0 {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    chain.drop_tx(&buy.signature);
    chain.set_slot(1_200);
    let fin = Finalizer::new(chain.clone(), db.store.clone(), h.indexer.clone(), h.sync.clone());
    // Blocks on the original's row lock until the delivery committed.
    assert_eq!(fin.run_once().await.unwrap().reverted, 1);
    assert_eq!(first.await.unwrap().delivered, 1);
    assert_eq!(db.count("SELECT count(*) FROM outbox WHERE kind = 'reverted'").await, 1);

    sink.delay_ms.store(0, Ordering::SeqCst);
    assert_eq!(d.run_once().await.unwrap().delivered, 1);
    let original = format!("{}:0", buy.signature);
    assert_eq!(sink.ids(), vec![original.clone(), format!("{original}:reverted")]);
    db.cleanup().await;
}

// ------------------------------------------------------------ finality

#[tokio::test]
#[ignore = "needs TEST_DATABASE_URL; run with --include-ignored"]
async fn finalizer_only_reverts_provably_dropped_transactions() {
    let db = require_db!();
    let chain = Arc::new(FakeChain::new());
    let h = indexer(&db.store, chain.clone(), 1000);
    let (buyer, sale) = (random_pubkey(), random_pubkey());
    db.store.watch(&sale, WatchKind::Address).await.unwrap();
    let old_history = buy_tx(900, &buyer, &sale, "old", 1);
    let fetchable = buy_tx(1_000, &buyer, &sale, "fetchable", 1);
    let live_hash = buy_tx(1_001, &buyer, &sale, "livehash", 1);
    let gone = buy_tx(1_002, &buyer, &sale, "gone", 1);
    for t in [&old_history, &fetchable, &live_hash, &gone] {
        chain.push_tx(t);
    }
    h.indexer.poll_all(&CancellationToken::new()).await.unwrap();
    let stored: Option<String> =
        scalar(&db, "SELECT recent_blockhash FROM tx_seen WHERE signature = $1", &gone.signature).await;
    assert!(stored.is_some(), "blockhash recorded at ingest");

    // All four: status null and > 150 slots old. Only `gone` is provably dropped.
    chain.set_minimum_ledger_slot(950); // node no longer has slot 900
    chain.drop_tx(&old_history.signature);
    chain.set_status(&fetchable.signature, None); // status lookup flaked; tx still there
    chain.set_status(&live_hash.signature, None);
    chain.hide_transaction(&live_hash.signature, true); // not found, but its blockhash is still valid
    chain.drop_tx(&gone.signature);
    chain.set_slot(1_300);

    let fin = Finalizer::new(chain.clone(), db.store.clone(), h.indexer.clone(), h.sync.clone());
    let s = fin.run_once().await.unwrap();
    assert_eq!((s.checked, s.reverted, s.undetermined), (4, 1, 3));
    let reverted: Vec<String> =
        sqlx::query_scalar("SELECT signature FROM tx_seen WHERE reverted").fetch_all(db.store.pool()).await.unwrap();
    assert_eq!(reverted, vec![gone.signature.clone()]);
    db.cleanup().await;
}

#[tokio::test]
#[ignore = "needs TEST_DATABASE_URL; run with --include-ignored"]
async fn finalizer_drains_a_backlog_larger_than_one_batch_and_skips_failed_txs() {
    let db = require_db!();
    let chain = Arc::new(FakeChain::new());
    let h = indexer(&db.store, chain.clone(), 1000);
    let (buyer, sale) = (random_pubkey(), random_pubkey());
    db.store.watch(&sale, WatchKind::Address).await.unwrap();
    let ok: Vec<BuiltTx> = (0..10).map(|i| buy_tx(100 + i, &buyer, &sale, &format!("o{i}"), 1)).collect();
    let failed: Vec<BuiltTx> = (0..5).map(|i| buy_builder(200 + i, &buyer, &sale, "f", 1).failed().build()).collect();
    for t in ok.iter().chain(&failed) {
        chain.push_tx(t);
    }
    h.indexer.poll_all(&CancellationToken::new()).await.unwrap();
    for t in ok.iter().chain(&failed) {
        chain.set_status(
            &t.signature,
            Some(SignatureStatus { slot: t.slot, err: t.err.clone(), confirmation_status: Some("finalized".into()) }),
        );
    }

    let fin = Finalizer::new(chain.clone(), db.store.clone(), h.indexer.clone(), h.sync.clone())
        .with_paging(3, Duration::from_secs(30));
    let s = fin.run_once().await.unwrap();
    assert_eq!((s.checked, s.finalized, s.pages), (10, 10, 4), "one round drains 4 pages of 3");
    assert_eq!(db.count("SELECT count(*) FROM tx_seen WHERE commitment = 'confirmed' AND NOT failed").await, 0);
    assert_eq!(db.count("SELECT count(*) FROM tx_seen WHERE failed").await, 5, "failed txs recorded …");
    assert_eq!(fin.run_once().await.unwrap().checked, 0, "… but never queued for finality");
    db.cleanup().await;
}

#[tokio::test]
#[ignore = "needs TEST_DATABASE_URL; run with --include-ignored"]
async fn signature_relanding_after_a_revert_is_flagged() {
    let db = require_db!();
    let chain = Arc::new(FakeChain::new());
    let h = indexer(&db.store, chain.clone(), 1000);
    let (buyer, sale) = (random_pubkey(), random_pubkey());
    db.store.watch(&sale, WatchKind::Address).await.unwrap();
    let buy = buy_tx(1_000, &buyer, &sale, "o1", 5);
    chain.push_tx(&buy);
    h.indexer.poll_all(&CancellationToken::new()).await.unwrap();
    chain.drop_tx(&buy.signature);
    chain.set_slot(1_200);
    let fin = Finalizer::new(chain.clone(), db.store.clone(), h.indexer.clone(), h.sync.clone());
    assert_eq!(fin.run_once().await.unwrap().reverted, 1);

    // The "dropped" tx shows up on chain after all.
    chain.push_tx(&buy);
    h.indexer.poll_all(&CancellationToken::new()).await.unwrap();
    let review: Option<String> = scalar(&db, "SELECT review FROM tx_seen WHERE signature = $1", &buy.signature).await;
    assert_eq!(review.as_deref(), Some("relanded_after_revert"));
    assert_eq!(metric(&h.metrics, r#"indexer_tx_review_total{reason="relanded_after_revert"}"#), Some(1.0));
    // Seen again later: no double counting.
    h.indexer.poll_all(&CancellationToken::new()).await.unwrap();
    assert_eq!(metric(&h.metrics, r#"indexer_tx_review_total{reason="relanded_after_revert"}"#), Some(1.0));
    db.cleanup().await;
}
