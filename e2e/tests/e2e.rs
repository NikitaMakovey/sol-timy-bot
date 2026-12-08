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
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use solana_keypair::Keypair;
use solana_signer::Signer;
use timy_e2e::{
    chain::{EscrowSale, LAMPORTS_PER_SOL, custom_error, memo_ix, transfer_ix},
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

// ------------------------------------------------------------------ (a)

/// Memo payment → exactly one `payment` webhook with the contract's fields;
/// underpayment is reported with the real lamports; non-payments emit nothing.
/// The first delivery is answered 503 to prove the dispatcher retries with the
/// byte-identical body.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs solana-test-validator + Postgres + indexer binary; run with --ignored"]
async fn a_memo_payment_webhook() -> Result<()> {
    let _g = serial().await;
    let h = Harness::start(HarnessOptions::new("payment")).await?;
    let chain = &h.chain;
    let api = &h.indexer.api;

    let payer = chain.funded_keypair(10 * LAMPORTS_PER_SOL).await?;
    let payout = Keypair::new().pubkey();
    let unwatched = Keypair::new().pubkey();
    chain.airdrop(&payout, LAMPORTS_PER_SOL).await?; // keep payout rent-exempt for tiny payments
    chain.airdrop(&unwatched, LAMPORTS_PER_SOL).await?;

    let w = api.watch(&[payout.to_string()], &[]).await?;
    assert_eq!(w, json!({ "ok": true, "added": { "addresses": [payout.to_string()], "collections": [] } }));
    let again = api.watch(&[payout.to_string()], &[]).await?;
    assert_eq!(again["added"]["addresses"], json!([]), "re-registering is a no-op");

    h.sink.fail_next(1);
    let p = payer.pubkey();
    let full = chain.send(&[transfer_ix(&p, &payout, 5_000_000), memo_ix("ord_pay_full_1", &p)], &payer, &[]).await?;
    // memo first: ixIndex is the index of the transfer (1)
    let under = chain.send(&[memo_ix("ord_pay_under_2", &p), transfer_ix(&p, &payout, 1_234)], &payer, &[]).await?;
    // not payments: no memo / memo that is not an order id / unwatched payout
    let no_memo = chain.send(&[transfer_ix(&p, &payout, 1_000)], &payer, &[]).await?;
    let bad_memo = chain.send(&[transfer_ix(&p, &payout, 1_000), memo_ix("not an order id!", &p)], &payer, &[]).await?;
    let unwatched_sig =
        chain.send(&[transfer_ix(&p, &unwatched, 1_000_000), memo_ix("ord_pay_unwatched", &p)], &payer, &[]).await?;

    h.sink
        .wait_until("2 accepted payment webhooks", WEBHOOK_WAIT, |ds| accepted_of_kind(ds, "payment").len() >= 2)
        .await?;
    // Prove the non-payments were actually *processed* (not just not yet
    // reached): both touch the watched payout, so they must be in tx_seen
    // with zero chain events; the unwatched one must be older than a fully
    // completed poll round.
    let pool = h.db.pool().await?;
    let non_payments = [no_memo.to_string(), bad_memo.to_string()];
    let deadline = std::time::Instant::now() + WEBHOOK_WAIT;
    loop {
        let seen: i64 = sqlx::query_scalar("SELECT count(*) FROM tx_seen WHERE signature = ANY($1)")
            .bind(&non_payments[..])
            .fetch_one(&pool)
            .await?;
        if seen == 2 {
            break;
        }
        ensure!(std::time::Instant::now() < deadline, "indexer never processed the non-payment txs ({seen}/2)");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let events: i64 = sqlx::query_scalar("SELECT count(*) FROM chain_events WHERE signature = ANY($1)")
        .bind(&non_payments[..])
        .fetch_one(&pool)
        .await?;
    assert_eq!(events, 0, "processed non-payments produced no chain events");
    let unwatched_slot = tx_slot(&h, &unwatched_sig).await?;
    api.wait_for("a poll round past the unwatched tx", WEBHOOK_WAIT, |api| async move {
        let hl = api.health().await?;
        Ok(hl["lastSlot"].as_u64().filter(|s| *s > unwatched_slot))
    })
    .await?;
    // The outbox has nothing pending, so every webhook that will ever exist was sent.
    api.wait_for("outbox drained", WEBHOOK_WAIT, |_| {
        let pool = pool.clone();
        async move {
            let n: i64 =
                sqlx::query_scalar("SELECT count(*) FROM outbox WHERE delivered_at IS NULL AND cancelled_at IS NULL")
                    .fetch_one(&pool)
                    .await?;
            Ok((n == 0).then_some(()))
        }
    })
    .await?;
    let ds = h.sink.deliveries();

    let payments = accepted_of_kind(&ds, "payment");
    let expected_ids = BTreeSet::from([format!("{full}:0"), format!("{under}:1")]);
    assert_eq!(payments.keys().cloned().collect::<BTreeSet<_>>(), expected_ids);
    for sig in [no_memo, bad_memo, unwatched_sig] {
        assert!(ds.iter().all(|d| d.signature() != sig.to_string()), "no webhook for non-payment {sig}");
    }
    assert!(ds.iter().all(|d| d.signature_ok), "every delivery carries a valid HMAC");

    let d = &payments[&format!("{full}:0")];
    assert_envelope(d, "payment", &full.to_string(), 0);
    assert_eq!(d.json.as_ref().unwrap()["slot"], tx_slot(&h, &full).await?);
    assert_eq!(
        d.data(),
        &json!({ "orderId": "ord_pay_full_1", "payer": p.to_string(), "payTo": payout.to_string(), "lamports": "5000000" })
    );
    let u = &payments[&format!("{under}:1")];
    assert_envelope(u, "payment", &under.to_string(), 1);
    assert_eq!(u.data()["lamports"], "1234", "underpayment is reported as-is");
    assert_eq!(u.data()["orderId"], "ord_pay_under_2");

    // Exactly one 503 was answered; its retry carried the byte-identical body.
    let rejected: Vec<&Delivery> = ds.iter().filter(|d| d.status == 503).collect();
    assert_eq!(rejected.len(), 1);
    let retried = ds.iter().find(|d| d.accepted() && d.id() == rejected[0].id()).expect("retried after 503");
    assert_eq!(retried.body, rejected[0].body);
    for (id, v) in h.sink.accepted_by_id() {
        assert_eq!(v.len(), 1, "{id} accepted more than once");
    }

    // Read API.
    let evs = api.order_events("ord_pay_full_1").await?;
    assert_eq!(evs.len(), 1);
    assert_eq!(evs[0]["id"], format!("{full}:0"));
    assert_eq!(evs[0]["reverted"], false);
    assert_eq!(evs[0]["data"], *d.data());
    assert!(api.order_events("ord_pay_unwatched").await?.is_empty());

    let metrics = api.metrics().await?;
    assert!(metrics.contains(r#"indexer_events_emitted_total{kind="payment"} 2"#), "metrics:\n{metrics}");

    h.teardown().await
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
    let w = api.watch(&[es.payout.to_string()], std::slice::from_ref(&c)).await?;
    assert_eq!(w["added"]["collections"], json!([c]));

    // Initial getProgramAccounts snapshot: all 3 assets owned by the host.
    let (host_s, sale_s) = (host.to_string(), es.sale.to_string());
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
    let outbox_pending: i64 =
        sqlx::query_scalar("SELECT count(*) FROM outbox WHERE delivered_at IS NULL").fetch_one(&pool).await?;
    assert_eq!(outbox_pending, 0);
    pool.close().await;

    h.teardown().await
}

// ------------------------------------------------------------------ (c)

/// `kill -9` mid-stream: payments keep landing while the indexer is dead; after
/// a restart on the same DB every payment is delivered, under exactly one
/// event id each, none lost. A second, graceful restart re-delivers nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs solana-test-validator + Postgres + indexer binary; run with --ignored"]
async fn c_crash_recovery() -> Result<()> {
    const BEFORE: usize = 15; // sent while the indexer runs (killed part-way through)
    const DURING: usize = 10; // sent while it is dead
    let _g = serial().await;
    let mut opts = HarnessOptions::new("crash");
    opts.poll_interval_ms = 1_000;
    let mut h = Harness::start(opts).await?;
    let chain = h.chain.clone();

    let payer = chain.funded_keypair(20 * LAMPORTS_PER_SOL).await?;
    let payout = Keypair::new().pubkey();
    chain.airdrop(&payout, LAMPORTS_PER_SOL).await?;
    h.indexer.api.watch(&[payout.to_string()], &[]).await?;

    let order = |i: usize| format!("ord_crash_{i:03}");
    let payer = std::sync::Arc::new(payer);
    let sent = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let sender = {
        let (chain, payer, sent) = (chain.clone(), payer.clone(), sent.clone());
        tokio::spawn(async move {
            let mut sigs = Vec::new();
            for i in 0..BEFORE {
                let p = payer.pubkey();
                let lamports = 1_000_000 + i as u64;
                let sig =
                    chain.send(&[transfer_ix(&p, &payout, lamports), memo_ix(&order(i), &p)], &payer, &[]).await?;
                sigs.push(sig);
                sent.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
            anyhow::Ok(sigs)
        })
    };
    // After a few webhooks, hold the next POST open and kill the indexer
    // while that delivery is in flight (sent, never acknowledged).
    h.sink.wait_until("3 payment webhooks", WEBHOOK_WAIT, |ds| accepted_of_kind(ds, "payment").len() >= 3).await?;
    h.sink.hold_next(1);
    let ds =
        h.sink.wait_until("a delivery held in flight", WEBHOOK_WAIT, |ds| ds.iter().any(|d| d.status == HELD)).await?;
    let held_id = ds.iter().find(|d| d.status == HELD).map(|d| d.id().to_owned()).expect("held");
    let sent_at_kill = sent.load(std::sync::atomic::Ordering::SeqCst);
    h.indexer.kill9().await?;
    let delivered_before_kill = h.sink.accepted_by_id().len();
    // Guard: the kill really happened mid-stream — the sender had not finished
    // (`sent` lags confirmation, so it can only under-count), and at least one
    // delivery was in flight and unacknowledged (the held POST).
    ensure!(sent_at_kill < BEFORE, "sender had already finished ({sent_at_kill}/{BEFORE}) at kill time");
    ensure!(!h.sink.accepted_by_id().contains_key(&held_id), "held delivery must not count as accepted");
    let mut sigs = sender.await??;
    for i in BEFORE..BEFORE + DURING {
        let p = payer.pubkey();
        sigs.push(
            chain.send(&[transfer_ix(&p, &payout, 1_000_000 + i as u64), memo_ix(&order(i), &p)], &payer, &[]).await?,
        );
    }
    println!(
        "killed indexer after {delivered_before_kill} deliveries ({sent_at_kill}/{BEFORE} sent, {held_id} in flight); restarting"
    );

    h.indexer.restart().await?;
    let total = BEFORE + DURING;
    h.sink
        .wait_until("all payments after restart", Duration::from_secs(60), |ds| {
            accepted_of_kind(ds, "payment").len() >= total
        })
        .await?;
    tokio::time::sleep(Duration::from_secs(3)).await;

    let by_id = h.sink.accepted_by_id();
    let expected: BTreeMap<String, String> =
        sigs.iter().enumerate().map(|(i, s)| (format!("{s}:0"), order(i))).collect();
    assert_eq!(by_id.keys().cloned().collect::<BTreeSet<_>>(), expected.keys().cloned().collect(), "id set");
    let mut orders_seen = HashSet::new();
    let mut redelivered = 0;
    for (id, v) in &by_id {
        let d = &v[0];
        assert_eq!(d.data()["orderId"], expected[id]);
        assert!(orders_seen.insert(expected[id].clone()), "order delivered under two ids");
        // At-least-once across a SIGKILL (POST done, commit lost): the server
        // dedupes by id; the body must be byte-identical.
        if v.len() > 1 {
            redelivered += v.len() - 1;
            assert!(v.iter().all(|x| x.body == d.body), "{id}: redelivered body differs");
        }
    }
    assert!(by_id.contains_key(&held_id), "the POST in flight at kill time was redelivered and accepted");
    println!("ids: {} distinct, {} redeliveries of an already-POSTed id across the kill", by_id.len(), redelivered);
    assert!(redelivered <= 32, "redeliveries bounded by one dispatcher batch, got {redelivered}");

    let pool = h.db.pool().await?;
    let (events, pending): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM chain_events WHERE kind = 'payment'),
                (SELECT count(*) FROM outbox WHERE delivered_at IS NULL)",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!((events, pending), (total as i64, 0));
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

/// Commitment (contract §2 "Indexer wire details"): an event is POSTed once,
/// labelled `confirmed`; the finalizer later promotes it to `finalized` in the
/// DB and `GET /v1/orders/:id/events`, without re-sending it. An indexer that
/// first sees the tx after it finalized labels it `finalized`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs solana-test-validator + Postgres + indexer binary; run with --ignored"]
async fn d_finalization() -> Result<()> {
    let _g = serial().await;
    let h = Harness::start(HarnessOptions::new("finality")).await?;
    let chain = &h.chain;
    let api = &h.indexer.api;

    let payer = chain.funded_keypair(5 * LAMPORTS_PER_SOL).await?;
    let payout = Keypair::new().pubkey();
    chain.airdrop(&payout, LAMPORTS_PER_SOL).await?;
    api.watch(&[payout.to_string()], &[]).await?;

    let p = payer.pubkey();
    let sig = chain.send(&[transfer_ix(&p, &payout, 2_000_000), memo_ix("ord_final_1", &p)], &payer, &[]).await?;
    let id = format!("{sig}:0");
    let ds = h
        .sink
        .wait_until("payment webhook", WEBHOOK_WAIT, |ds| ds.iter().any(|d| d.accepted() && d.id() == id))
        .await?;
    let first = ds.iter().find(|d| d.id() == id).unwrap().clone();
    assert_eq!(first.json.as_ref().unwrap()["commitment"], "confirmed");

    let ev: Value = api
        .wait_for("finalizer promotion", Duration::from_secs(120), |a| async move {
            let items = a.order_events("ord_final_1").await?;
            Ok(items.into_iter().find(|e| e["commitment"] == "finalized"))
        })
        .await?;
    assert_eq!(ev["id"], id);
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

    // Promotion is not re-sent (same id; the server dedupes by id anyway).
    tokio::time::sleep(Duration::from_secs(6)).await; // > one finalizer interval
    let all = h.sink.deliveries();
    assert_eq!(all.len(), 1, "exactly one POST in total: {:?}", all.iter().map(Delivery::id).collect::<Vec<_>>());

    // A fresh indexer (own DB) backfilling the already-finalized tx labels it finalized.
    let late = h.start_extra_indexer("late").await?;
    late.indexer.api.watch(&[payout.to_string()], &[]).await?;
    let lds = late.sink.wait_until("backfilled payment", WEBHOOK_WAIT, |ds| ds.iter().any(|d| d.id() == id)).await?;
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
