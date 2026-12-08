//! Outbox dispatcher tests against Postgres + a local axum webhook sink.
//! Requires `TEST_DATABASE_URL`; `#[ignore]`d by default (`cargo test -- --include-ignored`).

mod common;

use std::{
    collections::HashSet,
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use common::{SECRET, Sink, start_sink};
use timy_indexer::{
    backoff::Backoff,
    metrics::Metrics,
    outbox::{DispatchStats, Dispatcher, DispatcherConfig},
};
use tokio::sync::Notify;

async fn seed_outbox(db: &common::TestDb, n: usize) -> Vec<String> {
    let ids: Vec<String> = (0..n).map(|i| format!("sig{i:05}:0")).collect();
    let bodies: Vec<String> = ids
        .iter()
        .map(|id| {
            serde_json::json!({
                "id": id, "kind": "payment", "slot": 1, "signature": id.trim_end_matches(":0"),
                "commitment": "confirmed", "blockTime": null,
                "data": { "orderId": "o", "payer": "p", "payTo": "q", "lamports": "1" }
            })
            .to_string()
        })
        .collect();
    sqlx::query(
        "INSERT INTO outbox (id, event_id, kind, body) SELECT id, id, 'payment', body FROM UNNEST($1::text[], $2::text[]) AS u(id, body)",
    )
    .bind(&ids)
    .bind(&bodies)
    .execute(db.store.pool())
    .await
    .unwrap();
    ids
}

fn dispatcher(db: &common::TestDb, url: &str, secret: &str, batch: i64, backoff: Backoff) -> Dispatcher {
    let mut cfg = DispatcherConfig::new(url, secret);
    cfg.batch_size = batch;
    cfg.concurrency = 4;
    cfg.backoff = backoff;
    cfg.request_timeout = Duration::from_secs(5);
    Dispatcher::new(db.store.pool().clone(), cfg, Metrics::new(), Arc::new(Notify::new())).unwrap()
}

/// Drives `run_once` until the outbox is drained; returns rows this worker delivered.
async fn drain(d: &Dispatcher, db: &common::TestDb) -> usize {
    let mut delivered = 0;
    loop {
        let DispatchStats { claimed, delivered: n, .. } = d.run_once().await.unwrap();
        delivered += n;
        if claimed == 0 {
            if db.count("SELECT count(*) FROM outbox WHERE delivered_at IS NULL").await == 0 {
                return delivered;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}

#[tokio::test]
#[ignore = "needs TEST_DATABASE_URL; run with --include-ignored"]
async fn two_concurrent_dispatchers_never_double_deliver() {
    let db = require_db!();
    let sink = Arc::new(Sink::default());
    sink.delay_ms.store(3, Ordering::SeqCst); // widen the race window
    let url = start_sink(sink.clone()).await;
    let ids = seed_outbox(&db, 300).await;

    let fast = Backoff { base: Duration::from_millis(10), max: Duration::from_millis(50) };
    let d1 = dispatcher(&db, &url, SECRET, 8, fast);
    let d2 = dispatcher(&db, &url, SECRET, 8, fast);
    let (n1, n2) = tokio::join!(drain(&d1, &db), drain(&d2, &db));

    assert_eq!(n1 + n2, 300);
    assert!(n1 > 0 && n2 > 0, "both workers must have taken part (got {n1} / {n2})");
    let received = sink.ids();
    assert_eq!(received.len(), 300, "no duplicate deliveries");
    let unique: HashSet<&String> = received.iter().collect();
    assert_eq!(unique.len(), 300);
    assert_eq!(unique, ids.iter().collect::<HashSet<_>>());
    assert_eq!(sink.bad_signatures.load(Ordering::SeqCst), 0);
    assert_eq!(sink.requests.load(Ordering::SeqCst), 300);
    assert_eq!(
        db.count("SELECT count(*) FROM outbox WHERE delivered_at IS NOT NULL AND attempts = 1 AND last_status = 200")
            .await,
        300
    );
    db.cleanup().await;
}

#[tokio::test]
#[ignore = "needs TEST_DATABASE_URL; run with --include-ignored"]
async fn failed_deliveries_back_off_then_succeed() {
    let db = require_db!();
    let sink = Arc::new(Sink::default());
    sink.fail_first.store(3, Ordering::SeqCst);
    let url = start_sink(sink.clone()).await;
    seed_outbox(&db, 3).await;
    let backoff = Backoff { base: Duration::from_millis(400), max: Duration::from_secs(5) };
    let d = dispatcher(&db, &url, SECRET, 10, backoff);

    // The dispatcher stamps `next_attempt_at = now() + delay`, where now() is
    // its transaction's start: somewhere in [t0, t1]. Bounding against those
    // fixed points (not a later, moving now()) keeps this exact under load.
    let clock = || async {
        sqlx::query_scalar::<_, chrono::DateTime<chrono::Utc>>("SELECT clock_timestamp()")
            .fetch_one(db.store.pool())
            .await
            .unwrap()
    };
    let t0 = clock().await;
    let s = d.run_once().await.unwrap();
    let t1 = clock().await;
    assert_eq!((s.claimed, s.delivered, s.failed), (3, 0, 3));
    let within: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM outbox WHERE delivered_at IS NULL AND attempts = 1 AND last_status = 500
           AND last_error LIKE 'HTTP 500%'
           AND next_attempt_at >= $1 + interval '200 milliseconds'
           AND next_attempt_at <= $2 + interval '400 milliseconds'",
    )
    .bind(t0)
    .bind(t1)
    .fetch_one(db.store.pool())
    .await
    .unwrap();
    assert_eq!(within, 3, "attempt 1 waits within [base/2, base] of the dispatcher's clock");
    // Not due yet: nothing is claimed (only checkable while we are still
    // clearly before the earliest possible due time).
    if clock().await < t0 + chrono::Duration::milliseconds(150) {
        assert_eq!(d.run_once().await.unwrap().claimed, 0);
    }

    tokio::time::sleep(Duration::from_millis(450)).await;
    let s = d.run_once().await.unwrap();
    assert_eq!((s.claimed, s.delivered), (3, 3));
    assert_eq!(
        db.count("SELECT count(*) FROM outbox WHERE delivered_at IS NOT NULL AND attempts = 2 AND last_status = 200 AND last_error IS NULL").await,
        3
    );
    assert_eq!(sink.ids().len(), 3);
    db.cleanup().await;
}

#[tokio::test]
#[ignore = "needs TEST_DATABASE_URL; run with --include-ignored"]
async fn wrong_secret_is_rejected_by_receiver_and_retried() {
    let db = require_db!();
    let sink = Arc::new(Sink::default());
    let url = start_sink(sink.clone()).await;
    seed_outbox(&db, 1).await;
    let d = dispatcher(&db, &url, "a-different-secret-entirely", 10, Backoff::WEBHOOK);
    let s = d.run_once().await.unwrap();
    assert_eq!(s.failed, 1);
    assert_eq!(sink.bad_signatures.load(Ordering::SeqCst), 1);
    assert_eq!(db.count("SELECT count(*) FROM outbox WHERE last_status = 401 AND delivered_at IS NULL").await, 1);
    db.cleanup().await;
}

#[tokio::test]
#[ignore = "needs TEST_DATABASE_URL; run with --include-ignored"]
async fn unreachable_receiver_records_transport_error() {
    let db = require_db!();
    seed_outbox(&db, 2).await;
    // Port 9 (discard) on localhost: connection refused.
    let d = dispatcher(&db, "http://127.0.0.1:9/internal/chain-events", SECRET, 10, Backoff::WEBHOOK);
    let s = d.run_once().await.unwrap();
    assert_eq!(s.failed, 2);
    assert_eq!(
        db.count("SELECT count(*) FROM outbox WHERE last_status IS NULL AND last_error IS NOT NULL AND attempts = 1")
            .await,
        2
    );
    db.cleanup().await;
}
