//! Shared helpers for DB-backed integration tests.
//!
//! DB tests are `#[ignore]`d so a plain `cargo test` reports them as
//! *ignored* rather than silently passing. Run them with
//! `TEST_DATABASE_URL=postgres://postgres:postgres@127.0.0.1:55432/postgres cargo test -- --include-ignored`;
//! a DB test started without `TEST_DATABASE_URL` fails loudly. Each test gets
//! its own freshly migrated database.
#![allow(dead_code)]

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use axum::{Router, body::Bytes, extract::State, http::HeaderMap, http::StatusCode, routing::post};
use sqlx::{Connection, Executor, PgConnection, postgres::PgConnectOptions, postgres::PgPoolOptions};
use timy_indexer::{
    chain::ChainSource,
    config::Commitment,
    decoder::escrow::encode,
    fake::{BuiltTx, FakeChain, TxBuilder, random_pubkey},
    ingest::{Indexer, IngestConfig},
    metrics::Metrics,
    outbox::{self, SIGNATURE_HEADER},
    store::Store,
    sync_state::SyncState,
};
use tokio::sync::Notify;

pub const SECRET: &str = "test-webhook-secret-0123456789";
pub const ESCROW: &str = timy_indexer::DEFAULT_ESCROW_PROGRAM_ID;

pub struct TestDb {
    pub store: Store,
    admin_url: String,
    name: String,
}

#[macro_export]
macro_rules! require_db {
    () => {
        common::TestDb::create().await.expect(
            "TEST_DATABASE_URL is not set: DB tests must not pass without a database \
             (start one: docker run -d --name timy-pg-test -e POSTGRES_PASSWORD=postgres -p 55432:5432 postgres:17)",
        )
    };
}

impl TestDb {
    pub async fn create() -> Option<TestDb> {
        let db = Self::create_unmigrated().await?;
        db.store.migrate().await.expect("migrate");
        Some(db)
    }

    /// A fresh, empty database (no migrations applied).
    pub async fn create_unmigrated() -> Option<TestDb> {
        let admin_url = std::env::var("TEST_DATABASE_URL").ok()?;
        let name = format!("timy_test_{}", hex::encode(rand::random::<[u8; 6]>()));
        let mut admin = PgConnection::connect(&admin_url).await.expect("connect TEST_DATABASE_URL");
        admin.execute(sqlx::AssertSqlSafe(format!("CREATE DATABASE {name}"))).await.expect("create db");
        admin.close().await.ok();
        let opts: PgConnectOptions = admin_url.parse::<PgConnectOptions>().unwrap().database(&name);
        let pool = PgPoolOptions::new().max_connections(20).connect_with(opts).await.expect("connect test db");
        let store = Store::from_pool(pool);
        Some(TestDb { store, admin_url, name })
    }

    pub fn url(&self) -> String {
        // Same server, our database.
        let (base, _) = self.admin_url.rsplit_once('/').expect("db url has a path");
        format!("{base}/{}", self.name)
    }

    pub async fn cleanup(self) {
        self.store.pool().close().await;
        let mut admin = PgConnection::connect(&self.admin_url).await.unwrap();
        admin
            .execute(sqlx::AssertSqlSafe(format!("DROP DATABASE IF EXISTS {} WITH (FORCE)", self.name)))
            .await
            .unwrap();
    }

    pub async fn count(&self, sql: &'static str) -> i64 {
        sqlx::query_scalar(sql).fetch_one(self.store.pool()).await.unwrap()
    }
}

/// An escrow `buy` of a fresh asset from `sale` by `buyer` for `price`
/// lamports with order id `order` (one `escrow_purchase` at `ix_index` 0).
/// Returns the builder so callers can still mark it failed, truncate logs, …
pub fn buy_builder(slot: u64, buyer: &str, sale: &str, order: &str, price: u64) -> TxBuilder {
    let (asset, payout, coll) = (random_pubkey(), random_pubkey(), random_pubkey());
    TxBuilder::new(slot, buyer).escrow_ix(
        ESCROW,
        &[sale, &asset, &payout],
        &[&coll],
        &[encode::ticket_purchased(sale, &[1; 32], &asset, buyer, &payout, price, order, 1)],
    )
}

pub fn buy_tx(slot: u64, buyer: &str, sale: &str, order: &str, price: u64) -> BuiltTx {
    buy_builder(slot, buyer, sale, order, price).build()
}

pub struct Harness {
    pub chain: Arc<FakeChain>,
    pub indexer: Arc<Indexer>,
    pub sync: Arc<SyncState>,
    pub metrics: Metrics,
}

pub fn indexer(store: &Store, chain: Arc<FakeChain>, page_limit: usize) -> Harness {
    let sync = Arc::new(SyncState::default());
    let metrics = Metrics::new();
    let mut cfg = IngestConfig::new(ESCROW, Commitment::Confirmed);
    cfg.page_limit = page_limit;
    let indexer = Arc::new(Indexer::new(
        chain.clone() as Arc<dyn ChainSource>,
        store.clone(),
        metrics.clone(),
        cfg,
        sync.clone(),
        Arc::new(Notify::new()),
    ));
    Harness { chain, indexer, sync, metrics }
}

/// Local webhook receiver that verifies HMACs and records deliveries.
#[derive(Default)]
pub struct Sink {
    pub received: Mutex<Vec<String>>, // raw bodies, in arrival order
    pub bad_signatures: AtomicUsize,
    pub requests: AtomicUsize,
    /// Respond 500 to the first N requests.
    pub fail_first: AtomicUsize,
    pub delay_ms: AtomicUsize,
}

impl Sink {
    pub fn ids(&self) -> Vec<String> {
        self.received
            .lock()
            .unwrap()
            .iter()
            .map(|b| serde_json::from_str::<serde_json::Value>(b).unwrap()["id"].as_str().unwrap().to_owned())
            .collect()
    }
}

async fn sink_handler(State(sink): State<Arc<Sink>>, headers: HeaderMap, body: Bytes) -> StatusCode {
    sink.requests.fetch_add(1, Ordering::SeqCst);
    let delay = sink.delay_ms.load(Ordering::SeqCst);
    if delay > 0 {
        tokio::time::sleep(Duration::from_millis(delay as u64)).await;
    }
    let sig = headers.get(SIGNATURE_HEADER).and_then(|v| v.to_str().ok()).unwrap_or_default();
    if !outbox::verify(SECRET.as_bytes(), &body, sig) {
        sink.bad_signatures.fetch_add(1, Ordering::SeqCst);
        return StatusCode::UNAUTHORIZED;
    }
    if sink.fail_first.try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1)).is_ok() {
        return StatusCode::INTERNAL_SERVER_ERROR;
    }
    sink.received.lock().unwrap().push(String::from_utf8(body.to_vec()).unwrap());
    StatusCode::OK
}

/// Starts the sink on an ephemeral port; returns its URL.
pub async fn start_sink(sink: Arc<Sink>) -> String {
    let app = Router::new().route("/internal/chain-events", post(sink_handler)).with_state(sink);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}/internal/chain-events")
}
