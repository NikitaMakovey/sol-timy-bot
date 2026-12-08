//! End-to-end scenarios (contract §4 "end-to-end"). Each test brings up the
//! whole stack (solana-test-validator with timy_escrow + mpl-core, a fresh
//! Postgres database, the real `timy-indexer` binary, an HMAC-checking webhook
//! sink) and tears it down again.
//!
//! They are `#[ignore]`d so that a plain `cargo test` stays hermetic:
//!
//! ```sh
//! cargo test --test e2e -- --ignored --nocapture
//! ```
//!
//! Tests share fixed validator ports, so they serialize on a process-wide lock.

use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering as AtomicOrdering},
    },
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use solana_keypair::Keypair;
use solana_signer::Signer;
use timy_e2e::{
    chain::{EscrowSale, LAMPORTS_PER_SOL, custom_error},
    crosscheck::{self, CrossInput},
    harness::{Harness, HarnessOptions},
    indexer::IndexerApi,
    sink::{Delivery, HELD},
};
use timy_escrow_client as client;
use tokio::sync::{Mutex, MutexGuard};

/// Runtime-agnostic async lock: every `#[tokio::test]` has its own runtime.
static SERIAL: Mutex<()> = Mutex::const_new(());

async fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().await
}

const WEBHOOK_WAIT: Duration = Duration::from_secs(45);

fn accepted_of_kind(ds: &[Delivery], kind: &str) -> BTreeMap<String, Delivery> {
    ds.iter().filter(|d| d.accepted() && d.kind() == kind).map(|d| (d.id().to_owned(), d.clone())).collect()
}

/// Envelope fields common to every event (contract §2 "Webhook → server").
fn assert_envelope(d: &Delivery, kind: &str, signature: &str, ix_index: u32) {
    let j = d.json.as_ref().expect("json body");
    assert!(d.signature_ok, "x-timy-signature must verify");
    assert_eq!(j["id"], format!("{signature}:{ix_index}"));
    assert_eq!(j["kind"], kind);
    assert_eq!(j["signature"], signature);
    assert!(j["slot"].as_u64().is_some_and(|s| s > 0), "slot: {}", j["slot"]);
    assert!(j["blockTime"].as_i64().is_some_and(|t| t > 1_600_000_000), "blockTime: {}", j["blockTime"]);
    assert!(matches!(j["commitment"].as_str(), Some("confirmed" | "finalized")));
    let keys: BTreeSet<&str> = j.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(keys, BTreeSet::from(["id", "kind", "slot", "signature", "commitment", "blockTime", "data"]));
}

async fn tx_slot(h: &Harness, sig: &solana_signature::Signature) -> Result<u64> {
    let st = h.chain.rpc.get_signature_statuses(&[*sig]).await?.value.remove(0).context("no status")?;
    Ok(st.slot)
}

// ------------------------------------------------------------------ (b)

/// Escrow: create collection + assets, create_sale, deposit, buy, withdraw →
/// `deposit`, `escrow_purchase`, `withdraw` webhooks + indexer ownership reads.
/// A failed buy (asset already sold) lands on chain and emits nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs solana-test-validator + Postgres + indexer binary; run with --ignored"]
async fn b_escrow_flow() -> Result<()> {
    let _g = serial().await;
    let h = Harness::start(HarnessOptions::new("escrow")).await?;
    let chain = &h.chain;
    let api = &h.indexer.api;
    let price = LAMPORTS_PER_SOL / 10;

    let es = EscrowSale::create(chain, 3, price, 0).await?;
    let host = es.host.pubkey();
    let c = es.collection.to_string();
    let sale_s = es.sale.to_string();
    let w = api.watch(std::slice::from_ref(&sale_s), std::slice::from_ref(&c)).await?;
    assert_eq!(w, json!({ "ok": true, "added": { "addresses": [sale_s], "collections": [c] } }));
    let again = api.watch(std::slice::from_ref(&sale_s), std::slice::from_ref(&c)).await?;
    assert_eq!(again["added"], json!({ "addresses": [], "collections": [] }), "re-registering is a no-op");

    // Initial getProgramAccounts snapshot: all 3 assets owned by the host.
    let host_s = host.to_string();
    wait_items(
        api,
        "snapshot: 3 assets owned by host",
        |a| {
            let (c, host_s) = (c.clone(), host_s.clone());
            async move { a.collection_assets(&c, Some(&host_s)).await }
        },
        3,
    )
    .await?;

    // The server answers the first webhook with 503: the dispatcher must retry
    // it with the byte-identical body.
    h.sink.fail_next(1);
    let dep = es.deposit(chain, &es.assets).await?;
    assert_eq!(dep.len(), 1, "3 deposits fit into one tx");
    let ds =
        h.sink.wait_until("3 deposit webhooks", WEBHOOK_WAIT, |ds| accepted_of_kind(ds, "deposit").len() >= 3).await?;
    let deposits = accepted_of_kind(&ds, "deposit");
    for (i, asset) in es.assets.iter().enumerate() {
        let d = &deposits[&format!("{}:{i}", dep[0])];
        assert_envelope(d, "deposit", &dep[0].to_string(), i as u32);
        assert_eq!(d.data(), &json!({ "sale": es.sale.to_string(), "asset": asset.to_string() }));
    }
    wait_items(
        api,
        "3 assets owned by the Sale PDA",
        |a| {
            let (c, sale_s) = (c.clone(), sale_s.clone());
            async move { a.collection_assets(&c, Some(&sale_s)).await }
        },
        3,
    )
    .await?;

    // Buy asset 0.
    let buyer = chain.funded_keypair(2 * LAMPORTS_PER_SOL).await?;
    let payout_before = chain.balance(&es.payout).await?;
    let order_id = "ord_esc_buy_1";
    let buy = chain.send(&[es.buy_ix(&buyer.pubkey(), &es.assets[0], order_id)?], &buyer, &[]).await?;
    let buy_slot = tx_slot(&h, &buy).await?;

    let ds = h
        .sink
        .wait_until("escrow_purchase webhook", WEBHOOK_WAIT, |ds| !accepted_of_kind(ds, "escrow_purchase").is_empty())
        .await?;
    let purchases = accepted_of_kind(&ds, "escrow_purchase");
    let p = &purchases[&format!("{buy}:0")];
    assert_envelope(p, "escrow_purchase", &buy.to_string(), 0);
    assert_eq!(p.json.as_ref().unwrap()["slot"], buy_slot);
    assert_eq!(
        p.data(),
        &json!({
            "orderId": order_id,
            "sale": es.sale.to_string(),
            "eventIdHex": hex::encode(es.event_id),
            "asset": es.assets[0].to_string(),
            "buyer": buyer.pubkey().to_string(),
            "payout": es.payout.to_string(),
            "priceLamports": price.to_string(),
        })
    );

    // Chain state.
    assert_eq!(chain.core_owner(&es.assets[0]).await?, buyer.pubkey());
    assert_eq!(chain.balance(&es.payout).await? - payout_before, price);
    let sale = chain.sale(&es.sale).await?;
    assert_eq!((sale.listed, sale.sold, sale.withdrawn), (3, 1, 0));
    let (receipt, _) = client::find_receipt_pda(&es.sale, &buyer.pubkey());
    assert_eq!(chain.receipt(&receipt).await?.count, 1);

    // Reconcile server/web TS helpers against the Rust client on *real* chain
    // data: builders, the live Sale account bytes and the buy tx's logs.
    if crosscheck::tsx_bin().is_file() {
        let logs = chain.tx_logs(&buy).await?;
        let input = CrossInput {
            host,
            payout: es.payout,
            collection: es.collection,
            asset: es.assets[0],
            buyer: buyer.pubkey(),
            server_event_id: es.server_event_id.clone(),
            order_id: order_id.to_owned(),
            price_lamports: price,
            max_per_wallet: 0,
            sale_account: Some(chain.rpc.get_account_data(&es.sale).await?),
            logs: Some(logs.clone()),
        };
        let ts = crosscheck::assert_ts_matches_client(&input).await?;
        for side in ["server", "web"] {
            let s = &ts["saleAccount"][side];
            assert_eq!(s["host"], host.to_string(), "{side}");
            assert_eq!(s["payout"], es.payout.to_string(), "{side}");
            assert_eq!(s["priceLamports"], price.to_string(), "{side}");
            assert_eq!(
                (s["listed"].clone(), s["sold"].clone(), s["paused"].clone()),
                (json!(3), json!(1), json!(false))
            );
            assert_eq!(s["bump"], json!(sale.bump), "{side}");
        }
        let rust_events = client::parse_events_from_logs(&logs)?;
        let [client::EscrowEvent::Purchased(rp)] = rust_events.as_slice() else { panic!("{rust_events:?}") };
        let tp = &ts["purchases"][0];
        assert_eq!(ts["purchases"].as_array().map(Vec::len), Some(1));
        assert_eq!(tp["orderId"], order_id);
        assert_eq!(tp["asset"], rp.asset.to_string());
        assert_eq!(tp["buyer"], rp.buyer.to_string());
        assert_eq!(tp["eventIdHex"], hex::encode(rp.event_id));
        assert_eq!(tp["priceLamports"], rp.price_lamports.to_string());
        assert_eq!(tp["sold"], json!(rp.sold));
    } else {
        eprintln!("skipping TS cross-check: {} not installed", crosscheck::tsx_bin().display());
    }

    // Indexer ownership.
    let buyer_s = buyer.pubkey().to_string();
    let a0 = es.assets[0].to_string();
    let asset = api
        .wait_for("asset 0 owned by buyer", Duration::from_secs(30), |a| {
            let (a0, buyer_s) = (a0.clone(), buyer_s.clone());
            async move { Ok(a.asset(&a0).await?.filter(|v| v["owner"] == buyer_s)) }
        })
        .await?;
    assert_eq!(asset["id"], a0);
    assert_eq!(asset["collection"], c);
    assert_eq!(asset["name"], "E2E Ticket #0");
    assert_eq!(asset["standard"], "core");
    assert_eq!(asset["compressed"], false);
    assert_eq!(asset["programmable"], false);
    assert!(asset["image"].is_null());
    assert!(asset["slot"].as_u64().unwrap() >= buy_slot, "asset slot {} < buy slot {buy_slot}", asset["slot"]);
    let owned = api.owner_assets(&buyer_s, None).await?;
    assert_eq!(owned.iter().map(|v| v["id"].clone()).collect::<Vec<_>>(), vec![json!(a0)]);
    assert_eq!(api.owner_assets(&buyer_s, Some(&c)).await?.len(), 1);
    assert!(api.owner_assets(&buyer_s, Some(&Keypair::new().pubkey().to_string())).await?.is_empty());
    let evs = api.order_events(order_id).await?;
    assert_eq!(evs.len(), 1);
    assert_eq!(evs[0]["kind"], "escrow_purchase");
    assert_eq!(evs[0]["id"], format!("{buy}:0"));
    assert_eq!(evs[0]["reverted"], false);
    assert_eq!(evs[0]["data"], *p.data());
    assert!(api.asset(&Keypair::new().pubkey().to_string()).await?.is_none(), "unknown asset → 404");

    // A doomed buy of the same asset lands on chain (skip preflight) and fails
    // with AssetNotInSale; the indexer records it but must not emit anything.
    let buyer2 = chain.funded_keypair(2 * LAMPORTS_PER_SOL).await?;
    let fail = chain
        .submit_unchecked(
            &[es.buy_ix(&buyer2.pubkey(), &es.assets[0], "ord_esc_fail_2")?],
            &buyer2,
            &[],
            chain.blockhash().await?,
        )
        .await?;
    let outcome = chain.wait_outcome(&fail, Duration::from_secs(30)).await?;
    assert_eq!(outcome.as_ref().err().and_then(custom_error), Some(client::EscrowErrorCode::AssetNotInSale as u32));

    // Withdraw asset 2 back to the host.
    let wd = es.withdraw(chain, &es.assets[2]).await?;
    let ds =
        h.sink.wait_until("withdraw webhook", WEBHOOK_WAIT, |ds| !accepted_of_kind(ds, "withdraw").is_empty()).await?;
    let wdel = &accepted_of_kind(&ds, "withdraw")[&format!("{wd}:0")];
    assert_envelope(wdel, "withdraw", &wd.to_string(), 0);
    assert_eq!(wdel.data(), &json!({ "sale": es.sale.to_string(), "asset": es.assets[2].to_string() }));
    let a2 = es.assets[2].to_string();
    api.wait_for("asset 2 back with host", Duration::from_secs(30), |a| {
        let (a2, host) = (a2.clone(), host.to_string());
        async move { Ok(a.asset(&a2).await?.filter(|v| v["owner"] == host)) }
    })
    .await?;

    // The failed tx was ingested (tx_seen.failed) and produced no event.
    let pool = h.db.pool().await?;
    let fail_s = fail.to_string();
    let failed: bool = wait_db(|| async {
        Ok(sqlx::query_scalar::<_, bool>("SELECT failed FROM tx_seen WHERE signature = $1")
            .bind(&fail_s)
            .fetch_optional(&pool)
            .await?)
    })
    .await?;
    assert!(failed);
    tokio::time::sleep(Duration::from_secs(2)).await;
    let all = h.sink.deliveries();
    assert!(all.iter().all(|d| d.signature() != fail_s), "failed tx must not be emitted");
    let by_id = h.sink.accepted_by_id();
    assert_eq!(by_id.len(), 5, "3 deposits + 1 purchase + 1 withdraw: {:?}", by_id.keys());
    assert!(by_id.values().all(|v| v.len() == 1), "no duplicate deliveries");
    assert!(all.iter().all(|d| d.signature_ok), "every delivery carries a valid HMAC");
    // Exactly one 503 was answered; its retry carried the byte-identical body.
    let rejected: Vec<&Delivery> = all.iter().filter(|d| d.status == 503).collect();
    assert_eq!(rejected.len(), 1);
    assert_eq!(by_id[rejected[0].id()][0].body, rejected[0].body, "retry after 503 is byte-identical");
    assert!(api.order_events("ord_esc_fail_2").await?.is_empty(), "failed buy has no events");
    let outbox_pending: i64 =
        sqlx::query_scalar("SELECT count(*) FROM outbox WHERE delivered_at IS NULL").fetch_one(&pool).await?;
    assert_eq!(outbox_pending, 0);
    pool.close().await;

    let metrics = h.indexer.api.metrics().await?;
    for (kind, n) in [("deposit", 3), ("escrow_purchase", 1), ("withdraw", 1), ("reverted", 0)] {
        let line = format!(r#"indexer_events_emitted_total{{kind="{kind}"}} {n}"#);
        assert!(metrics.lines().any(|l| l == line), "missing `{line}` in metrics:\n{metrics}");
    }
    assert!(!metrics.contains(r#"kind="payment""#), "no legacy payment kind");

    h.teardown().await
}

// ------------------------------------------------------------------ (c)

/// `kill -9` mid-stream: escrow buys keep landing while the indexer is dead;
/// after a restart on the same DB every purchase is delivered, under exactly
/// one event id each, none lost — including the POST that was in flight at
/// kill time. A second, graceful restart re-delivers nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs solana-test-validator + Postgres + indexer binary; run with --ignored"]
async fn c_crash_recovery() -> Result<()> {
    const BEFORE: usize = 15; // bought while the indexer runs (killed part-way through)
    const DURING: usize = 10; // bought while it is dead
    const TOTAL: usize = BEFORE + DURING;
    let _g = serial().await;
    let mut opts = HarnessOptions::new("crash");
    opts.poll_interval_ms = 1_000;
    let mut h = Harness::start(opts).await?;
    let chain = h.chain.clone();

    // One sale with TOTAL deposited tickets; the stream is TOTAL sequential buys
    // (max_per_wallet = 0: one buyer may buy them all).
    let es = Arc::new(EscrowSale::create(&chain, TOTAL, LAMPORTS_PER_SOL / 1_000, 0).await?);
    h.indexer.api.watch(&[es.sale.to_string()], &[]).await?;
    es.deposit(&chain, &es.assets).await?;
    let ds = h
        .sink
        .wait_until("all deposit webhooks", WEBHOOK_WAIT, |ds| accepted_of_kind(ds, "deposit").len() >= TOTAL)
        .await?;
    let deposit_ids: BTreeSet<String> = accepted_of_kind(&ds, "deposit").into_keys().collect();
    assert_eq!(deposit_ids.len(), TOTAL);

    let buyer = Arc::new(chain.funded_keypair(5 * LAMPORTS_PER_SOL).await?);
    let order = |i: usize| format!("ord_crash_{i:03}");
    let sent = Arc::new(AtomicUsize::new(0));
    let sender = {
        let (chain, es, buyer, sent) = (chain.clone(), es.clone(), buyer.clone(), sent.clone());
        tokio::spawn(async move {
            let mut sigs = Vec::new();
            for i in 0..BEFORE {
                let ix = es.buy_ix(&buyer.pubkey(), &es.assets[i], &order(i))?;
                sigs.push(chain.send(&[ix], &buyer, &[]).await?);
                sent.fetch_add(1, AtomicOrdering::SeqCst);
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
            anyhow::Ok(sigs)
        })
    };
    // After a few purchase webhooks, hold the next POST open and kill the
    // indexer while that delivery is in flight (sent, never acknowledged).
    h.sink
        .wait_until("3 purchase webhooks", WEBHOOK_WAIT, |ds| accepted_of_kind(ds, "escrow_purchase").len() >= 3)
        .await?;
    h.sink.hold_next(1);
    let ds =
        h.sink.wait_until("a delivery held in flight", WEBHOOK_WAIT, |ds| ds.iter().any(|d| d.status == HELD)).await?;
    let held = ds.iter().find(|d| d.status == HELD).expect("held").clone();
    let held_id = held.id().to_owned();
    let sent_at_kill = sent.load(AtomicOrdering::SeqCst);
    h.indexer.kill9().await?;
    let delivered_before_kill = h.sink.accepted_by_id().len();
    // Guard: the kill really happened mid-stream — the sender had not finished
    // (`sent` lags confirmation, so it can only under-count), and a purchase
    // delivery was in flight and unacknowledged (the held POST).
    ensure!(sent_at_kill < BEFORE, "sender had already finished ({sent_at_kill}/{BEFORE}) at kill time");
    ensure!(held.kind() == "escrow_purchase", "held delivery is a purchase, got {}", held.kind());
    ensure!(!h.sink.accepted_by_id().contains_key(&held_id), "held delivery must not count as accepted");
    let mut sigs = sender.await??;
    for i in BEFORE..TOTAL {
        sigs.push(chain.send(&[es.buy_ix(&buyer.pubkey(), &es.assets[i], &order(i))?], &buyer, &[]).await?);
    }
    println!(
        "killed indexer after {delivered_before_kill} deliveries ({sent_at_kill}/{BEFORE} bought, {held_id} in flight); restarting"
    );

    h.indexer.restart().await?;
    h.sink
        .wait_until("all purchases after restart", Duration::from_secs(60), |ds| {
            accepted_of_kind(ds, "escrow_purchase").len() >= TOTAL
        })
        .await?;
    tokio::time::sleep(Duration::from_secs(3)).await;

    let by_id = h.sink.accepted_by_id();
    // purchase id -> (order id, asset)
    let expected: BTreeMap<String, (String, String)> =
        sigs.iter().enumerate().map(|(i, s)| (format!("{s}:0"), (order(i), es.assets[i].to_string()))).collect();
    let mut all_expected: BTreeSet<String> = expected.keys().cloned().collect();
    all_expected.extend(deposit_ids.iter().cloned());
    assert_eq!(
        by_id.keys().cloned().collect::<BTreeSet<_>>(),
        all_expected,
        "id set: every purchase + deposit, nothing else"
    );
    let mut orders_seen = HashSet::new();
    let mut redelivered = 0;
    for (id, v) in &by_id {
        let d = &v[0];
        if let Some((order_id, asset)) = expected.get(id) {
            assert_eq!(d.kind(), "escrow_purchase");
            assert_eq!(d.data()["orderId"], *order_id);
            assert_eq!(d.data()["asset"], *asset);
            assert_eq!(d.data()["buyer"], buyer.pubkey().to_string());
            assert!(orders_seen.insert(order_id.clone()), "order delivered under two ids");
        }
        // At-least-once across a SIGKILL (POST done, commit lost): the server
        // dedupes by id; the body must be byte-identical.
        if v.len() > 1 {
            redelivered += v.len() - 1;
            assert!(v.iter().all(|x| x.body == d.body), "{id}: redelivered body differs");
        }
    }
    assert_eq!(orders_seen.len(), TOTAL);
    assert!(by_id.contains_key(&held_id), "the POST in flight at kill time was redelivered and accepted");
    assert_eq!(by_id[&held_id][0].body, held.body, "redelivery of the in-flight POST is byte-identical");
    println!("ids: {} distinct, {} redeliveries of an already-POSTed id across the kill", by_id.len(), redelivered);
    assert!(redelivered <= 32, "redeliveries bounded by one dispatcher batch, got {redelivered}");

    let sale = chain.sale(&es.sale).await?;
    assert_eq!((sale.listed, sale.sold), (TOTAL as u32, TOTAL as u32));
    let pool = h.db.pool().await?;
    let (purchases, deposits, pending): (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM chain_events WHERE kind = 'escrow_purchase'),
                (SELECT count(*) FROM chain_events WHERE kind = 'deposit'),
                (SELECT count(*) FROM outbox WHERE delivered_at IS NULL)",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!((purchases, deposits, pending), (TOTAL as i64, TOTAL as i64, 0));
    pool.close().await;

    // Graceful restart: nothing is re-sent.
    let before = h.sink.deliveries().len();
    let status = h.indexer.terminate().await?;
    assert!(status.success(), "SIGTERM exit status {status}");
    h.indexer.restart().await?;
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert_eq!(h.sink.deliveries().len(), before, "no deliveries after a clean restart");
    assert_eq!(h.indexer.starts, 3);

    h.teardown().await
}

// ------------------------------------------------------------------ (d)

/// Commitment (contract §2 "Indexer wire details"): an escrow purchase is
/// POSTed once, labelled `confirmed`; the finalizer later promotes it to
/// `finalized` in the DB and `GET /v1/orders/:id/events`, without re-sending
/// it. An indexer that first sees the tx after it finalized labels it
/// `finalized`, with every other envelope field identical.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs solana-test-validator + Postgres + indexer binary; run with --ignored"]
async fn d_finalization() -> Result<()> {
    let _g = serial().await;
    let h = Harness::start(HarnessOptions::new("finality")).await?;
    let chain = &h.chain;
    let api = &h.indexer.api;

    let es = EscrowSale::create(chain, 1, LAMPORTS_PER_SOL / 100, 0).await?;
    api.watch(&[es.sale.to_string()], &[]).await?;
    let dep = es.deposit(chain, &es.assets).await?;
    let dep_id = format!("{}:0", dep[0]);
    let buyer = chain.funded_keypair(LAMPORTS_PER_SOL).await?;
    let sig = chain.send(&[es.buy_ix(&buyer.pubkey(), &es.assets[0], "ord_final_1")?], &buyer, &[]).await?;
    let id = format!("{sig}:0");
    let ds = h
        .sink
        .wait_until("purchase webhook", WEBHOOK_WAIT, |ds| ds.iter().any(|d| d.accepted() && d.id() == id))
        .await?;
    let first = ds.iter().find(|d| d.id() == id).unwrap().clone();
    assert_eq!(first.kind(), "escrow_purchase");
    assert_eq!(first.json.as_ref().unwrap()["commitment"], "confirmed");

    let ev: Value = api
        .wait_for("finalizer promotion", Duration::from_secs(120), |a| async move {
            let items = a.order_events("ord_final_1").await?;
            Ok(items.into_iter().find(|e| e["commitment"] == "finalized"))
        })
        .await?;
    assert_eq!(ev["id"], id);
    assert_eq!(ev["kind"], "escrow_purchase");
    assert_eq!(ev["reverted"], false);
    let finalized_status = chain
        .rpc
        .get_signature_statuses(&[sig])
        .await?
        .value
        .remove(0)
        .and_then(|s| s.confirmation_status)
        .context("status")?;
    assert_eq!(format!("{finalized_status:?}"), "Finalized");

    let pool = h.db.pool().await?;
    let (tx_commitment, finalized_at_set, ev_commitment): (String, bool, String) = sqlx::query_as(
        "SELECT t.commitment, t.finalized_at IS NOT NULL, e.commitment
         FROM tx_seen t JOIN chain_events e ON e.signature = t.signature WHERE t.signature = $1",
    )
    .bind(sig.to_string())
    .fetch_one(&pool)
    .await?;
    assert_eq!((tx_commitment.as_str(), finalized_at_set, ev_commitment.as_str()), ("finalized", true, "finalized"));
    pool.close().await;

    // Promotion is not re-sent (same id; the server dedupes by id anyway):
    // one POST for the deposit, one for the purchase, nothing else.
    tokio::time::sleep(Duration::from_secs(6)).await; // > one finalizer interval
    let all = h.sink.deliveries();
    let ids: Vec<&str> = all.iter().map(Delivery::id).collect();
    assert_eq!(ids.len(), 2, "exactly one POST per event: {ids:?}");
    assert_eq!(ids.iter().copied().collect::<BTreeSet<_>>(), BTreeSet::from([dep_id.as_str(), id.as_str()]));

    // A fresh indexer (own DB) backfilling the already-finalized tx labels it finalized.
    let late = h.start_extra_indexer("late").await?;
    late.indexer.api.watch(&[es.sale.to_string()], &[]).await?;
    let lds = late.sink.wait_until("backfilled purchase", WEBHOOK_WAIT, |ds| ds.iter().any(|d| d.id() == id)).await?;
    let backfilled = lds.iter().find(|d| d.id() == id).unwrap();
    assert!(backfilled.signature_ok);
    let (a, b) = (first.json.unwrap(), backfilled.json.clone().unwrap());
    assert_eq!(b["commitment"], "finalized");
    for k in ["id", "kind", "slot", "signature", "blockTime", "data"] {
        assert_eq!(a[k], b[k], "field {k} must not depend on which indexer saw the tx");
    }
    late.teardown().await?;

    let health = api.health().await?;
    assert_eq!(health["ok"], true);
    assert!(health["lastSlot"].as_u64().unwrap() > 0);
    assert!(health["lagSlots"].as_u64().unwrap() < 100, "health: {health}");

    h.teardown().await
}

// ------------------------------------------------------------------ helpers

async fn wait_items<F, Fut>(api: &IndexerApi, what: &str, f: F, n: usize) -> Result<Vec<Value>>
where
    F: Fn(IndexerApi) -> Fut,
    Fut: std::future::Future<Output = Result<Vec<Value>>>,
{
    api.wait_for(what, Duration::from_secs(30), |a| {
        let fut = f(a);
        async move { Ok(Some(fut.await?).filter(|v: &Vec<Value>| v.len() == n)) }
    })
    .await
}

async fn wait_db<T, F, Fut>(f: F) -> Result<T>
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = Result<Option<T>>>,
{
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(v) = f().await? {
            return Ok(v);
        }
        ensure!(std::time::Instant::now() < deadline, "timed out waiting for DB row");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}
