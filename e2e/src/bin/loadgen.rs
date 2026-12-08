//! `loadgen` — N buyers race for M escrowed assets through `timy_escrow::buy`.
//!
//! Brings up the full stack (validator + indexer + Postgres + webhook sink),
//! deposits M Core assets into a Sale (`max_per_wallet = 1`), then releases N
//! funded buyers at once. Every buyer repeatedly picks a random asset from the
//! first `--pool` still-unsold assets (forcing heavy contention on the same
//! accounts) and submits `buy` with `skip_preflight`, so losing transactions
//! really land on chain and fail with `AssetNotInSale`.
//!
//! Asserts: exactly M successful purchases, 0 double-sales (unique owners,
//! `sold == M`, payout delta == M·price), exactly M `escrow_purchase` webhooks
//! (one per successful signature, none for failed ones), indexer ownership ==
//! chain ownership. Measures detect latency (tx first seen `confirmed` by a
//! 50 ms status poller → webhook received). Writes a markdown report.
//!
//! ```sh
//! cargo run --release --bin loadgen -- [--buyers 200] [--assets 50] [--pool 5]
//!     [--price-lamports 10000000] [--max-attempts 200] [--poll-ms 2000] [--no-ws]
//!     [--out ../docs/loadtest-results.md]
//! ```
//! Exit code: 0 all checks passed, 1 a check failed (report still written), 2 harness error.

use std::{
    collections::{HashMap, HashSet},
    fmt::Write as _,
    path::PathBuf,
    process::ExitCode,
    sync::{Arc, Mutex, RwLock},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail};
use rand::Rng;
use solana_keypair::Keypair;
use solana_signature::Signature;
use solana_signer::Signer;
use timy_e2e::{
    chain::{ConfirmPush, EscrowSale, LAMPORTS_PER_SOL, StatusWatcher, custom_error, sign},
    harness::{Harness, HarnessOptions},
    indexer::histogram_sum_count,
    sink::Delivery,
    stats::{Summary, summarize},
};
use timy_escrow_client::{self as client, EscrowErrorCode, Pubkey};

#[derive(Debug, Clone)]
struct Args {
    buyers: usize,
    assets: usize,
    pool: usize,
    price_lamports: u64,
    max_attempts: usize,
    poll_ms: u64,
    ws: bool,
    out: PathBuf,
}

impl Args {
    fn parse() -> Result<Self> {
        let mut a = Self {
            buyers: 200,
            assets: 50,
            pool: 5,
            price_lamports: 10_000_000,
            max_attempts: 200,
            poll_ms: 2_000,
            ws: true,
            out: timy_e2e::repo_root().join("docs/loadtest-results.md"),
        };
        let mut it = std::env::args().skip(1);
        while let Some(flag) = it.next() {
            let mut val = || it.next().with_context(|| format!("{flag} needs a value"));
            match flag.as_str() {
                "--buyers" => a.buyers = val()?.parse()?,
                "--assets" => a.assets = val()?.parse()?,
                "--pool" => a.pool = val()?.parse()?,
                "--price-lamports" => a.price_lamports = val()?.parse()?,
                "--max-attempts" => a.max_attempts = val()?.parse()?,
                "--poll-ms" => a.poll_ms = val()?.parse()?,
                "--no-ws" => a.ws = false,
                "--out" => a.out = PathBuf::from(val()?),
                "-h" | "--help" => {
                    println!(
                        "loadgen [--buyers N] [--assets M] [--pool P] [--price-lamports L] [--max-attempts K] \
                         [--poll-ms MS] [--no-ws] [--out FILE]"
                    );
                    std::process::exit(0);
                }
                other => bail!("unknown argument {other}"),
            }
        }
        anyhow::ensure!(a.assets > 0 && a.buyers >= a.assets, "need buyers >= assets > 0");
        anyhow::ensure!(a.pool > 0, "--pool must be > 0");
        Ok(a)
    }
}

#[derive(Debug, Clone)]
enum Outcome {
    Success,
    Failed(Option<u32>, String),
    Timeout,
    SendError(String),
}

#[derive(Debug, Clone)]
struct Attempt {
    buyer: usize,
    asset: Pubkey,
    order_id: String,
    sig: Option<Signature>,
    submitted_at: Instant,
    confirmed_at: Option<Instant>,
    outcome: Outcome,
}

struct Check {
    name: String,
    expected: String,
    actual: String,
    pass: bool,
}

struct Checks(Vec<Check>);

impl Checks {
    fn eq<T: PartialEq + std::fmt::Display>(&mut self, name: &str, expected: T, actual: T) {
        let pass = expected == actual;
        self.0.push(Check { name: name.into(), expected: expected.to_string(), actual: actual.to_string(), pass });
    }
    fn all_pass(&self) -> bool {
        self.0.iter().all(|c| c.pass)
    }
}

#[tokio::main(flavor = "multi_thread")]
async fn main() -> ExitCode {
    let args = match Args::parse() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("loadgen: {e:#}");
            return ExitCode::from(2);
        }
    };
    match run(args).await {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("loadgen: harness error: {e:#}");
            ExitCode::from(2)
        }
    }
}

async fn run(args: Args) -> Result<bool> {
    let mut opts = HarnessOptions::new("loadgen");
    opts.poll_interval_ms = args.poll_ms;
    opts.ws_hints = args.ws;
    eprintln!("[loadgen] starting validator + postgres + indexer …");
    let h = Harness::start(opts).await?;
    let result = race(&h, &args).await;
    eprintln!("[loadgen] tearing down …");
    h.teardown().await?;
    result
}

async fn race(h: &Harness, args: &Args) -> Result<bool> {
    let chain = &h.chain;
    let api = &h.indexer.api;
    let m = args.assets;

    // ---- setup -----------------------------------------------------------
    let t_setup = Instant::now();
    eprintln!("[loadgen] creating collection + {m} assets + sale");
    let es = Arc::new(EscrowSale::create(chain, m, args.price_lamports, 1).await?);
    api.watch(&[es.payout.to_string()], &[es.collection.to_string()]).await?;
    es.deposit(chain, &es.assets).await?;
    h.sink
        .wait_until("all deposit webhooks", Duration::from_secs(180), |ds| {
            ds.iter().filter(|d| d.accepted() && d.kind() == "deposit").count() >= m
        })
        .await?;
    let (c, sale_s) = (es.collection.to_string(), es.sale.to_string());
    api.wait_for("indexer: all assets in the Sale", Duration::from_secs(60), |a| {
        let (c, sale_s) = (c.clone(), sale_s.clone());
        async move { Ok((a.collection_assets(&c, Some(&sale_s)).await?.len() == m).then_some(())) }
    })
    .await?;

    eprintln!("[loadgen] funding {} buyers", args.buyers);
    let per_buyer = args.price_lamports + LAMPORTS_PER_SOL / 20; // price + receipt rent + fees
    let funder = chain.funded_keypair(per_buyer * args.buyers as u64 + 10 * LAMPORTS_PER_SOL).await?;
    let buyers: Vec<Arc<Keypair>> = (0..args.buyers).map(|_| Arc::new(Keypair::new())).collect();
    let buyer_keys: Vec<Pubkey> = buyers.iter().map(|k| k.pubkey()).collect();
    chain.fund_many(&funder, &buyer_keys, per_buyer).await?;
    let setup_secs = t_setup.elapsed().as_secs_f64();
    let payout_before = chain.balance(&es.payout).await?;
    let deliveries_before = h.sink.deliveries().len();

    // ---- race ------------------------------------------------------------
    let unsold = Arc::new(Mutex::new(es.assets.clone()));
    let blockhash = Arc::new(RwLock::new(chain.blockhash().await?));
    let refresher = {
        let (chain, bh) = (chain.clone(), blockhash.clone());
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(500)).await;
                if let Ok(h) = chain.blockhash().await {
                    *bh.write().unwrap() = h;
                }
            }
        })
    };
    let watcher = StatusWatcher::spawn(chain.clone(), Duration::from_millis(50));
    let push = ConfirmPush::connect(&h.validator.cfg.ws_url()).await?;
    let attempts: Arc<Mutex<Vec<Attempt>>> = Arc::default();
    let barrier = Arc::new(tokio::sync::Barrier::new(args.buyers + 1));

    eprintln!("[loadgen] releasing {} buyers on {m} assets (pool {})", args.buyers, args.pool);
    let mut tasks = tokio::task::JoinSet::new();
    for (b, kp) in buyers.iter().enumerate() {
        let (chain, es, kp) = (chain.clone(), es.clone(), kp.clone());
        let (unsold, blockhash, watcher, push, attempts, barrier) =
            (unsold.clone(), blockhash.clone(), watcher.clone(), push.clone(), attempts.clone(), barrier.clone());
        let (pool, max_attempts) = (args.pool, args.max_attempts);
        tasks.spawn(async move {
            barrier.wait().await;
            for attempt in 0..max_attempts {
                let asset = {
                    let u = unsold.lock().unwrap();
                    if u.is_empty() {
                        break;
                    }
                    u[rand::rng().random_range(0..pool.min(u.len()))]
                };
                let order_id = format!("lg{b:03}a{attempt:03}");
                let ix = es.buy_ix(&kp.pubkey(), &asset, &order_id).expect("order id fits");
                let tx = sign(&[ix], &kp, &[], *blockhash.read().unwrap());
                // Subscribe before sending so the confirmed notification cannot be missed.
                let pushed = push.subscribe(tx.signatures[0]).await.ok();
                let submitted_at = Instant::now();
                let mut rec = Attempt {
                    buyer: b,
                    asset,
                    order_id,
                    sig: None,
                    submitted_at,
                    confirmed_at: None,
                    outcome: Outcome::Timeout,
                };
                let sig = match chain.send_signed_unchecked(&tx).await {
                    Ok(s) => s,
                    Err(e) => {
                        rec.outcome = Outcome::SendError(format!("{e:#}"));
                        attempts.lock().unwrap().push(rec);
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        continue;
                    }
                };
                rec.sig = Some(sig);
                let res = watcher.wait(sig, Duration::from_secs(40)).await;
                // Confirmed instant = earliest of WS push and the 50 ms poller.
                let res = match (res, pushed) {
                    (Some((polled, outcome)), Some(mut rx)) => {
                        let at = match tokio::time::timeout(Duration::from_millis(200), &mut rx).await {
                            Ok(Ok(ws)) => ws.min(polled),
                            _ => polled,
                        };
                        Some((at, outcome))
                    }
                    (r, _) => r,
                };
                let stop = match res {
                    Some((t, Ok(()))) => {
                        rec.confirmed_at = Some(t);
                        rec.outcome = Outcome::Success;
                        unsold.lock().unwrap().retain(|a| *a != asset);
                        true
                    }
                    Some((t, Err(e))) => {
                        rec.confirmed_at = Some(t);
                        let code = custom_error(&e);
                        if code == Some(EscrowErrorCode::AssetNotInSale as u32) {
                            unsold.lock().unwrap().retain(|a| *a != asset);
                        }
                        rec.outcome = Outcome::Failed(code, format!("{e:?}"));
                        code == Some(EscrowErrorCode::WalletLimitReached as u32)
                    }
                    None => false, // Timeout: retry (a later success is caught by the wallet limit)
                };
                attempts.lock().unwrap().push(rec);
                if stop {
                    break;
                }
            }
        });
    }
    barrier.wait().await;
    let t_race = Instant::now();
    while let Some(r) = tasks.join_next().await {
        r.context("buyer task panicked")?;
    }
    let race_secs = t_race.elapsed().as_secs_f64();
    refresher.abort();
    let attempts = Arc::try_unwrap(attempts).map_err(|_| anyhow::anyhow!("attempts still shared"))?.into_inner()?;
    eprintln!("[loadgen] race done in {race_secs:.2}s, {} attempts", attempts.len());

    // ---- authoritative chain tally ----------------------------------------
    let all_sigs: Vec<Signature> = attempts.iter().filter_map(|a| a.sig).collect();
    let mut landed_ok: HashSet<Signature> = HashSet::new();
    let mut landed_failed: HashSet<Signature> = HashSet::new();
    // Program error code of every landed-and-failed tx (None = not a custom error).
    let mut failed_codes: HashMap<Signature, Option<u32>> = HashMap::new();
    for chunk in all_sigs.chunks(256) {
        let st = chain.rpc.get_signature_statuses_with_history(chunk).await?.value;
        for (sig, s) in chunk.iter().zip(st) {
            match s.map(|s| s.status) {
                Some(Ok(())) => {
                    landed_ok.insert(*sig);
                }
                Some(Err(e)) => {
                    landed_failed.insert(*sig);
                    failed_codes.insert(*sig, custom_error(&e));
                }
                None => {}
            }
        }
    }
    let by_sig: HashMap<Signature, &Attempt> = attempts.iter().filter_map(|a| a.sig.map(|s| (s, a))).collect();

    // ---- webhooks ---------------------------------------------------------
    let wait_res = h
        .sink
        .wait_until("escrow_purchase webhooks", Duration::from_secs(120), |ds| {
            ds[deliveries_before..].iter().filter(|d| d.accepted() && d.kind() == "escrow_purchase").count() >= m
        })
        .await;
    if let Err(e) = &wait_res {
        eprintln!("[loadgen] {e:#}");
    }
    tokio::time::sleep(Duration::from_secs(3)).await; // late duplicates would show up here
    let ds: Vec<Delivery> = h.sink.deliveries()[deliveries_before..].to_vec();
    let purchases: Vec<&Delivery> = ds.iter().filter(|d| d.accepted() && d.kind() == "escrow_purchase").collect();
    let mut first_by_id: HashMap<String, &Delivery> = HashMap::new();
    let mut duplicate_posts = 0usize;
    for d in &purchases {
        if first_by_id.insert(d.id().to_owned(), d).is_some() {
            duplicate_posts += 1;
        }
    }

    // ---- checks -----------------------------------------------------------
    let mut ck = Checks(Vec::new());
    ck.eq("successful buy transactions (chain)", m, landed_ok.len());
    let sale = chain.sale(&es.sale).await?;
    ck.eq("Sale.sold", m as u32, sale.sold);
    ck.eq("Sale.listed", m as u32, sale.listed);
    let payout_delta = chain.balance(&es.payout).await? - payout_before;
    ck.eq("payout balance delta (lamports)", m as u64 * args.price_lamports, payout_delta);

    let mut owners = HashMap::new();
    for a in &es.assets {
        owners.insert(*a, chain.core_owner(a).await?);
    }
    let unique_owners: HashSet<Pubkey> = owners.values().copied().collect();
    ck.eq("distinct asset owners (no double-sale)", m, unique_owners.len());
    let buyer_set: HashSet<Pubkey> = buyer_keys.iter().copied().collect();
    ck.eq("assets still owned by the Sale", 0, owners.values().filter(|o| **o == es.sale).count());
    ck.eq("assets owned by a racing buyer", m, owners.values().filter(|o| buyer_set.contains(o)).count());
    let success_matches_owner = landed_ok
        .iter()
        .filter(|s| by_sig.get(s).is_some_and(|a| owners.get(&a.asset) == Some(&buyer_keys[a.buyer])))
        .count();
    ck.eq("successful sigs whose (asset → buyer) matches chain owner", m, success_matches_owner);
    let mut receipts_ok = 0;
    for o in &unique_owners {
        let (r, _) = client::find_receipt_pda(&es.sale, o);
        if chain.receipt(&r).await.map(|r| r.count).ok() == Some(1) {
            receipts_ok += 1;
        }
    }
    ck.eq("winner receipts with count == 1", m, receipts_ok);

    // Contention really happened, and every loss was a clean program rejection.
    if args.buyers > m {
        ck.eq("contention observed (landed-and-failed buys > 0)", true, !landed_failed.is_empty());
    }
    let allowed = [EscrowErrorCode::AssetNotInSale as u32, EscrowErrorCode::WalletLimitReached as u32];
    let unexpected: Vec<String> = failed_codes
        .iter()
        .filter(|(_, c)| !c.is_some_and(|c| allowed.contains(&c)))
        .map(|(s, c)| format!("{s}:{c:?}"))
        .collect();
    ck.eq("failed buys with an error other than 6002/6004", 0, unexpected.len());
    if !unexpected.is_empty() {
        eprintln!("[loadgen] unexpected failures: {unexpected:?}");
    }

    // Losers paid nothing but fees: balance delta == 5000 lamports per landed tx.
    const SIGNATURE_FEE: u64 = 5_000;
    let mut landed_per_buyer = vec![0u64; buyer_keys.len()];
    for sig in landed_ok.iter().chain(&landed_failed) {
        if let Some(a) = by_sig.get(sig) {
            landed_per_buyer[a.buyer] += 1;
        }
    }
    let mut loser_balance_ok = 0usize;
    let mut losers = 0usize;
    for (chunk_i, chunk) in buyer_keys.chunks(100).enumerate() {
        let accs = chain.rpc.get_multiple_accounts(chunk).await?;
        for (j, (key, acc)) in chunk.iter().zip(accs).enumerate() {
            if unique_owners.contains(key) {
                continue; // a winner
            }
            losers += 1;
            let bal = acc.map_or(0, |a| a.lamports);
            if per_buyer.checked_sub(bal) == Some(SIGNATURE_FEE * landed_per_buyer[chunk_i * 100 + j]) {
                loser_balance_ok += 1;
            }
        }
    }
    ck.eq("losers charged exactly the tx fees (no lamports lost to the race)", losers, loser_balance_ok);

    ck.eq("escrow_purchase webhooks (distinct ids)", m, first_by_id.len());
    ck.eq("duplicate escrow_purchase POSTs", 0, duplicate_posts);
    let webhook_sigs: HashSet<String> = first_by_id.values().map(|d| d.signature().to_owned()).collect();
    let ok_sigs: HashSet<String> = landed_ok.iter().map(ToString::to_string).collect();
    ck.eq("webhook signatures == successful signatures", true, webhook_sigs == ok_sigs);
    let failed_s: HashSet<String> = landed_failed.iter().map(ToString::to_string).collect();
    ck.eq("webhooks for failed txs", 0, ds.iter().filter(|d| failed_s.contains(d.signature())).count());
    let data_ok = first_by_id
        .values()
        .filter(|d| {
            let Ok(sig) = d.signature().parse::<Signature>() else { return false };
            by_sig.get(&sig).is_some_and(|a| {
                let x = d.data();
                x["asset"] == a.asset.to_string()
                    && x["buyer"] == buyer_keys[a.buyer].to_string()
                    && x["orderId"] == a.order_id
                    && x["priceLamports"].as_str() == Some(args.price_lamports.to_string().as_str())
                    && x["sale"] == es.sale.to_string()
            })
        })
        .count();
    ck.eq("webhook payload matches the tx (asset, buyer, orderId, price)", m, data_ok);
    ck.eq("deliveries with invalid HMAC", 0, ds.iter().filter(|d| !d.signature_ok).count());

    // Indexer ownership converges to chain ownership.
    let c = es.collection.to_string();
    let chain_owner_s: HashMap<String, String> = owners.iter().map(|(a, o)| (a.to_string(), o.to_string())).collect();
    let indexer_match = api
        .wait_for("indexer ownership == chain", Duration::from_secs(60), |a| {
            let (c, want) = (c.clone(), chain_owner_s.clone());
            async move {
                let items = a.collection_assets(&c, None).await?;
                let n = items
                    .iter()
                    .filter(|v| v["id"].as_str().and_then(|id| want.get(id)).is_some_and(|o| v["owner"] == *o))
                    .count();
                Ok((n == want.len()).then_some(n))
            }
        })
        .await
        .unwrap_or(0);
    ck.eq("indexer owner == chain owner (assets)", m, indexer_match);

    // ---- latency ----------------------------------------------------------
    let mut detect = Vec::new();
    let mut e2e = Vec::new();
    let mut confirm = Vec::new();
    for d in first_by_id.values() {
        let Ok(sig) = d.signature().parse::<Signature>() else { continue };
        let Some(a) = by_sig.get(&sig) else { continue };
        if let Some(c) = a.confirmed_at {
            detect.push(ms_between(c, d.at));
            confirm.push(ms_between(a.submitted_at, c));
        }
        e2e.push(ms_between(a.submitted_at, d.at));
    }
    let metrics = api.metrics().await.unwrap_or_default();
    let idx_detect = histogram_sum_count(&metrics, "indexer_detect_latency_seconds");
    let idx_webhook = histogram_sum_count(&metrics, "indexer_webhook_delivery_seconds");

    // ---- report -----------------------------------------------------------
    let counts = Counts::from(&attempts);
    let version = chain.rpc.get_version().await.map(|v| v.solana_core).unwrap_or_default();
    let report = render_report(&RenderInput {
        args,
        ck: &ck,
        counts: &counts,
        landed_ok: landed_ok.len(),
        landed_failed: landed_failed.len(),
        race_secs,
        setup_secs,
        detect: summarize(&detect),
        confirm: summarize(&confirm),
        e2e: summarize(&e2e),
        idx_detect,
        idx_webhook,
        version: &version,
        webhooks_total: purchases.len(),
    });
    println!("{report}");
    if let Some(dir) = args.out.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&args.out, &report).with_context(|| format!("write {}", args.out.display()))?;
    eprintln!("[loadgen] report written to {}", args.out.display());
    Ok(ck.all_pass())
}

fn ms_between(a: Instant, b: Instant) -> f64 {
    if b >= a { (b - a).as_secs_f64() * 1e3 } else { -((a - b).as_secs_f64() * 1e3) }
}

#[derive(Default)]
struct Counts {
    attempts: usize,
    success: usize,
    not_in_sale: usize,
    wallet_limit: usize,
    other_failed: usize,
    timeouts: usize,
    send_errors: usize,
    other_examples: Vec<String>,
}

impl Counts {
    fn from(attempts: &[Attempt]) -> Self {
        let mut c = Counts { attempts: attempts.len(), ..Default::default() };
        for a in attempts {
            match &a.outcome {
                Outcome::Success => c.success += 1,
                Outcome::Failed(Some(code), _) if *code == EscrowErrorCode::AssetNotInSale as u32 => c.not_in_sale += 1,
                Outcome::Failed(Some(code), _) if *code == EscrowErrorCode::WalletLimitReached as u32 => {
                    c.wallet_limit += 1
                }
                Outcome::Failed(_, e) => {
                    c.other_failed += 1;
                    if c.other_examples.len() < 3 {
                        c.other_examples.push(e.clone());
                    }
                }
                Outcome::Timeout => c.timeouts += 1,
                Outcome::SendError(e) => {
                    c.send_errors += 1;
                    if c.other_examples.len() < 3 {
                        c.other_examples.push(e.clone());
                    }
                }
            }
        }
        c
    }
}

struct RenderInput<'a> {
    args: &'a Args,
    ck: &'a Checks,
    counts: &'a Counts,
    landed_ok: usize,
    landed_failed: usize,
    race_secs: f64,
    setup_secs: f64,
    detect: Option<Summary>,
    confirm: Option<Summary>,
    e2e: Option<Summary>,
    idx_detect: Option<(f64, f64)>,
    idx_webhook: Option<(f64, f64)>,
    version: &'a str,
    webhooks_total: usize,
}

fn render_report(r: &RenderInput) -> String {
    let a = r.args;
    let mut s = String::new();
    let verdict = if r.ck.all_pass() { "PASS" } else { "FAIL" };
    let _ = writeln!(s, "# Load test results — escrow `buy` race ({verdict})\n");
    let _ = writeln!(
        s,
        "Generated {} by `e2e/src/bin/loadgen.rs` against a local `solana-test-validator` {} \
         (real `timy_escrow.so` + `mpl_core.so`), the real `timy-indexer` binary, Postgres 17 (Docker) \
         and an in-process HMAC-checking webhook sink.\n",
        utc_now(),
        r.version
    );
    let _ = writeln!(
        s,
        "Command: `cargo run --release --bin loadgen -- --buyers {} --assets {} --pool {} --price-lamports {} --max-attempts {} --poll-ms {}{}`\n",
        a.buyers,
        a.assets,
        a.pool,
        a.price_lamports,
        a.max_attempts,
        a.poll_ms,
        if a.ws { "" } else { " --no-ws" }
    );

    let _ = writeln!(s, "## Setup\n\n| parameter | value |\n|---|---|");
    let _ = writeln!(s, "| buyers (N) | {} |", a.buyers);
    let _ = writeln!(s, "| assets in the Sale (M) | {} |", a.assets);
    let _ = writeln!(s, "| contention pool (each attempt picks from the first P unsold assets) | {} |", a.pool);
    let _ = writeln!(s, "| price | {} lamports |", a.price_lamports);
    let _ = writeln!(s, "| max_per_wallet | 1 |");
    let _ = writeln!(s, "| submission | `skip_preflight`, losers land on chain and fail |");
    let _ = writeln!(s, "| indexer | poll {} ms, WebSocket hints {} |", a.poll_ms, if a.ws { "on" } else { "off" });
    let _ = writeln!(
        s,
        "| setup time (collection, {} mints, sale, deposits, funding) | {:.1} s |\n",
        a.assets, r.setup_secs
    );

    let _ = writeln!(s, "## Correctness\n\n| check | expected | actual | result |\n|---|---|---|---|");
    for c in &r.ck.0 {
        let _ =
            writeln!(s, "| {} | {} | {} | {} |", c.name, c.expected, c.actual, if c.pass { "ok" } else { "**FAIL**" });
    }

    let c = r.counts;
    let _ = writeln!(s, "\n## Contention\n\n| metric | value |\n|---|---|");
    let _ = writeln!(s, "| buy transactions submitted | {} |", c.attempts);
    let _ = writeln!(s, "| landed OK (chain, authoritative) | {} |", r.landed_ok);
    let _ = writeln!(s, "| landed and failed (chain) | {} |", r.landed_failed);
    let _ = writeln!(s, "| … failed `AssetNotInSale` (6002, lost the race) | {} |", c.not_in_sale);
    let _ = writeln!(s, "| … failed `WalletLimitReached` (6004) | {} |", c.wallet_limit);
    let _ = writeln!(s, "| … failed other | {} |", c.other_failed);
    let _ = writeln!(s, "| not confirmed within 40 s (retried) | {} |", c.timeouts);
    let _ = writeln!(s, "| RPC send errors | {} |", c.send_errors);
    let _ = writeln!(s, "| race wall-clock | {:.2} s |", r.race_secs);
    let _ = writeln!(s, "| successful buys / s | {:.1} |", r.landed_ok as f64 / r.race_secs.max(1e-9));
    let _ = writeln!(s, "| attempts per successful buy | {:.2} |", c.attempts as f64 / r.landed_ok.max(1) as f64);
    let _ = writeln!(s, "| escrow_purchase webhooks received (accepted POSTs) | {} |", r.webhooks_total);
    for e in &c.other_examples {
        let _ = writeln!(s, "| example error | `{}` |", e.replace('|', "\\|"));
    }

    let _ = writeln!(
        s,
        "\n## Latency (ms)\n\n| measurement | n | min | p50 | p95 | p99 | max | mean |\n|---|---|---|---|---|---|---|---|"
    );
    for (name, sum) in [
        ("**indexer detect: tx confirmed → webhook received**", r.detect),
        ("tx submitted → confirmed (client view)", r.confirm),
        ("tx submitted → webhook received", r.e2e),
    ] {
        match sum {
            Some(x) => {
                let _ = writeln!(
                    s,
                    "| {name} | {} | {:.0} | {:.0} | {:.0} | {:.0} | {:.0} | {:.0} |",
                    x.n, x.min, x.p50, x.p95, x.p99, x.max, x.mean
                );
            }
            None => {
                let _ = writeln!(s, "| {name} | 0 | – | – | – | – | – | – |");
            }
        }
    }
    let mean = |v: Option<(f64, f64)>| {
        v.filter(|(_, n)| *n > 0.0).map(|(sum, n)| format!("{:.0} ms over {n} samples", sum / n * 1e3))
    };
    let _ = writeln!(s, "\nIndexer self-reported (`/metrics`, whole run incl. setup):\n");
    let _ = writeln!(
        s,
        "- `indexer_detect_latency_seconds` (block_time → processed; block_time has 1 s resolution) mean: {}",
        mean(r.idx_detect).unwrap_or_else(|| "n/a".into())
    );
    let _ = writeln!(
        s,
        "- `indexer_webhook_delivery_seconds` mean: {}\n",
        mean(r.idx_webhook).unwrap_or_else(|| "n/a".into())
    );

    let _ = writeln!(s, "## Method\n");
    let _ = writeln!(
        s,
        "- \"Confirmed\" = the earliest of (a) the client's own WebSocket `signatureSubscribe` notification at `confirmed` (subscribed before sending; the same push path the indexer's `logsSubscribe` hint rides on) and (b) a shared 50 ms `getSignatureStatuses` poller. The outcome (ok / error code) always comes from the poller."
    );
    let _ = writeln!(
        s,
        "- Counts on the chain side come from `getSignatureStatuses(searchTransactionHistory)` over every submitted signature, the Sale account, every asset's Core owner and the payout balance, not from client-side bookkeeping."
    );
    let _ = writeln!(
        s,
        "- Webhook checks use the accepted POSTs recorded by the sink after the race started (deposit webhooks from setup are excluded)."
    );
    let _ = writeln!(
        s,
        "- Single-machine numbers: validator, indexer, Postgres and {} client tasks share one host, so absolute latencies are indicative only.",
        a.buyers
    );
    s
}

/// `YYYY-MM-DD HH:MM:SS UTC` without a date-time dependency.
fn utc_now() -> String {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(mo <= 2);
    format!("{y:04}-{mo:02}-{d:02} {:02}:{:02}:{:02} UTC", rem / 3600, rem % 3600 / 60, rem % 60)
}
