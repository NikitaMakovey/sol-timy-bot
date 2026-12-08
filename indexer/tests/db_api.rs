//! HTTP API and full-application tests (Postgres + fake chain + webhook sink).
//! Requires `TEST_DATABASE_URL`; `#[ignore]`d by default (`cargo test -- --include-ignored`).

mod common;

use std::{
    collections::HashMap,
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use axum::{
    body::Body,
    http::{Request, StatusCode, header},
};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use timy_indexer::{
    api::{ApiState, router},
    app,
    chain::ChainSource,
    config::Config,
    fake::{FakeChain, random_pubkey},
    ingest::IngestCommand,
    metrics::Metrics,
    store::WatchKind,
    sync_state::SyncState,
};
use tokio::sync::{Notify, mpsc};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use common::{ESCROW, SECRET, Sink, buy_tx, start_sink};

const TOKEN: &str = "api-token-0123456789abcdef";

async fn call(app: &axum::Router, req: Request<Body>) -> (StatusCode, Value) {
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let v = serde_json::from_slice(&bytes).unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into()));
    (status, v)
}

fn get(uri: &str) -> Request<Body> {
    Request::get(uri).body(Body::empty()).unwrap()
}

fn post_watch(body: Value, token: Option<&str>) -> Request<Body> {
    let mut b = Request::post("/v1/watch").header(header::CONTENT_TYPE, "application/json");
    if let Some(t) = token {
        b = b.header(header::AUTHORIZATION, format!("Bearer {t}"));
    }
    b.body(Body::from(body.to_string())).unwrap()
}

#[tokio::test]
#[ignore = "needs TEST_DATABASE_URL; run with --include-ignored"]
async fn api_endpoints() {
    let db = require_db!();
    let (tx, mut rx) = mpsc::channel(16);
    let watch_changed = Arc::new(Notify::new());
    let sync = Arc::new(SyncState::default());
    sync.observe_chain_slot(120);
    sync.mark_synced(100);
    let app = router(ApiState {
        store: db.store.clone(),
        metrics: Metrics::new(),
        sync,
        api_token: TOKEN.into(),
        commands: tx,
        watch_changed: watch_changed.clone(),
    });

    let (s, v) = call(&app, get("/health")).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v, json!({ "ok": true, "lastSlot": 100, "lagSlots": 20 }));

    let (payout, coll) = (random_pubkey(), random_pubkey());
    let body = json!({ "addresses": [payout], "collections": [coll] });
    assert_eq!(call(&app, post_watch(body.clone(), None)).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(call(&app, post_watch(body.clone(), Some("wrong-token-0123456789"))).await.0, StatusCode::UNAUTHORIZED);
    let (s, v) = call(&app, post_watch(json!({ "addresses": ["nope"] }), Some(TOKEN))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(v["error"].as_str().unwrap().contains("invalid address"));
    assert_eq!(call(&app, post_watch(json!({ "bogus": [] }), Some(TOKEN))).await.0, StatusCode::BAD_REQUEST);

    let (s, v) = call(&app, post_watch(body.clone(), Some(TOKEN))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v, json!({ "ok": true, "added": { "addresses": [payout], "collections": [coll] } }));
    let mut cmds = vec![];
    while let Ok(c) = rx.try_recv() {
        cmds.push(c);
    }
    assert_eq!(cmds, vec![IngestCommand::Snapshot(coll.clone()), IngestCommand::Poll(payout.clone())]);
    tokio::time::timeout(Duration::from_millis(100), watch_changed.notified()).await.expect("hints notified");
    // re-registering is idempotent
    let (_, v) = call(&app, post_watch(body, Some(TOKEN))).await;
    assert_eq!(v["added"], json!({ "addresses": [], "collections": [] }));
    let kinds: HashMap<String, WatchKind> =
        db.store.watched().await.unwrap().into_iter().map(|w| (w.address, w.kind)).collect();
    assert_eq!(kinds[&payout], WatchKind::Address);
    assert_eq!(kinds[&coll], WatchKind::Collection);

    // assets
    let (asset, owner) = (random_pubkey(), random_pubkey());
    db.store
        .upsert_assets(&timy_indexer::store::AssetBatch {
            slot: 77,
            upserts: vec![timy_indexer::store::AssetRow {
                id: asset.clone(),
                collection: Some(coll.clone()),
                owner: owner.clone(),
                name: "Ticket #1".into(),
                uri: "https://x/1.json".into(),
            }],
            burned: vec![],
        })
        .await
        .unwrap();
    let dto = json!({
        "id": asset, "name": "Ticket #1", "image": null, "owner": owner, "collection": coll,
        "standard": "core", "compressed": false, "programmable": false, "slot": 77
    });
    assert_eq!(call(&app, get(&format!("/v1/assets/{asset}"))).await, (StatusCode::OK, dto.clone()));
    assert_eq!(call(&app, get(&format!("/v1/assets/{}", random_pubkey()))).await.0, StatusCode::NOT_FOUND);
    assert_eq!(call(&app, get("/v1/assets/xyz")).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(
        call(&app, get(&format!("/v1/owners/{owner}/assets?collection={coll}"))).await,
        (StatusCode::OK, json!({ "items": [dto.clone()] }))
    );
    assert_eq!(
        call(&app, get(&format!("/v1/owners/{owner}/assets?collection={}", random_pubkey()))).await.1,
        json!({ "items": [] })
    );
    assert_eq!(
        call(&app, get(&format!("/v1/collections/{coll}/assets?owner={owner}"))).await.1,
        json!({ "items": [dto.clone()] })
    );
    assert_eq!(call(&app, get(&format!("/v1/collections/{coll}/assets"))).await.1, json!({ "items": [dto] }));
    assert_eq!(call(&app, get("/v1/orders/unknown/events")).await.1, json!({ "items": [] }));
    assert_eq!(call(&app, get("/v1/orders/bad%20id/events")).await.0, StatusCode::BAD_REQUEST);

    let res = app.clone().oneshot(get("/metrics")).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let text = String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    assert!(text.contains("indexer_outbox_pending"));
    db.cleanup().await;
}

/// Full wiring (ingest + finalizer + dispatcher + HTTP) against the fake chain:
/// escrow purchases flow to the webhook, the order is queryable, and cancellation
/// shuts every task down cleanly.
#[tokio::test]
#[ignore = "needs TEST_DATABASE_URL; run with --include-ignored"]
async fn full_app_delivers_webhooks_and_shuts_down_gracefully() {
    let db = require_db!();
    let sink = Arc::new(Sink::default());
    let sink_url = start_sink(sink.clone()).await;
    let chain = Arc::new(FakeChain::new());
    let (buyer, sale) = (random_pubkey(), random_pubkey());
    db.store.watch(ESCROW, WatchKind::Program).await.unwrap();
    db.store.watch(&sale, WatchKind::Address).await.unwrap();
    for i in 0..5u64 {
        chain.push_tx(&buy_tx(10 + i, &buyer, &sale, &format!("app{i}"), 100));
    }

    let env = HashMap::from([
        ("DATABASE_URL", db.url()),
        ("SERVER_WEBHOOK_URL", sink_url),
        ("INDEXER_WEBHOOK_SECRET", SECRET.to_string()),
        ("INDEXER_API_TOKEN", TOKEN.to_string()),
        ("LISTEN_ADDR", "127.0.0.1:0".to_string()),
        ("POLL_INTERVAL_MS", "100".to_string()),
    ]);
    let cfg = Config::from_lookup(|k| env.get(k).cloned()).unwrap();
    let cancel = CancellationToken::new();
    let handle =
        tokio::spawn(app::run_with(cfg, db.store.clone(), chain.clone() as Arc<dyn ChainSource>, cancel.clone()));

    let wait_for = |n: usize| {
        let sink = sink.clone();
        async move {
            tokio::time::timeout(Duration::from_secs(10), async {
                while sink.ids().len() < n {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .expect("webhooks delivered in time")
        }
    };
    wait_for(5).await;
    // New activity while running is picked up by the periodic poll.
    chain.push_tx(&buy_tx(20, &buyer, &sale, "app5", 100));
    wait_for(6).await;

    cancel.cancel();
    tokio::time::timeout(Duration::from_secs(15), handle).await.expect("shutdown within grace").unwrap().unwrap();

    let mut ids = sink.ids();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 6);
    assert_eq!(sink.bad_signatures.load(Ordering::SeqCst), 0);
    assert_eq!(db.count("SELECT count(*) FROM outbox WHERE delivered_at IS NULL").await, 0);
    let ev = db.store.events_by_order("app3").await.unwrap();
    assert_eq!(ev.len(), 1);
    assert_eq!(ev[0].kind, "escrow_purchase");
    assert_eq!((ev[0].data["sale"].as_str(), ev[0].data["buyer"].as_str()), (Some(&*sale), Some(&*buyer)));
    db.cleanup().await;
}
