# Load test results — escrow `buy` race (PASS)

Generated 2026-12-08 13:34:03 UTC by `e2e/src/bin/loadgen.rs` against a local `solana-test-validator` 4.1.1 (real `timy_escrow.so` + `mpl_core.so`), the real `timy-indexer` binary, Postgres 17 (Docker) and an in-process HMAC-checking webhook sink.

Command: `cargo run --release --bin loadgen -- --buyers 200 --assets 50 --pool 5 --price-lamports 10000000 --max-attempts 200 --poll-ms 2000`

## Setup

| parameter | value |
|---|---|
| buyers (N) | 200 |
| assets in the Sale (M) | 50 |
| contention pool (each attempt picks from the first P unsold assets) | 5 |
| price | 10000000 lamports |
| max_per_wallet | 1 |
| submission | `skip_preflight`, losers land on chain and fail |
| indexer | poll 2000 ms, WebSocket hints on |
| setup time (collection, 50 mints, sale, deposits, funding) | 5.8 s |

## Correctness

| check | expected | actual | result |
|---|---|---|---|
| successful buy transactions (chain) | 50 | 50 | ok |
| Sale.sold | 50 | 50 | ok |
| Sale.listed | 50 | 50 | ok |
| payout balance delta (lamports) | 500000000 | 500000000 | ok |
| distinct asset owners (no double-sale) | 50 | 50 | ok |
| assets still owned by the Sale | 0 | 0 | ok |
| assets owned by a racing buyer | 50 | 50 | ok |
| successful sigs whose (asset → buyer) matches chain owner | 50 | 50 | ok |
| winner receipts with count == 1 | 50 | 50 | ok |
| escrow_purchase webhooks (distinct ids) | 50 | 50 | ok |
| duplicate escrow_purchase POSTs | 0 | 0 | ok |
| webhook signatures == successful signatures | true | true | ok |
| webhooks for failed txs | 0 | 0 | ok |
| webhook payload matches the tx (asset, buyer, orderId, price) | 50 | 50 | ok |
| deliveries with invalid HMAC | 0 | 0 | ok |
| indexer owner == chain owner (assets) | 50 | 50 | ok |

## Contention

| metric | value |
|---|---|
| buy transactions submitted | 1780 |
| landed OK (chain, authoritative) | 50 |
| landed and failed (chain) | 1730 |
| … failed `AssetNotInSale` (6002, lost the race) | 1730 |
| … failed `WalletLimitReached` (6004) | 0 |
| … failed other | 0 |
| not confirmed within 40 s (retried) | 0 |
| RPC send errors | 0 |
| race wall-clock | 5.56 s |
| successful buys / s | 9.0 |
| attempts per successful buy | 35.60 |
| escrow_purchase webhooks received (accepted POSTs) | 50 |

## Latency (ms)

| measurement | n | min | p50 | p95 | p99 | max | mean |
|---|---|---|---|---|---|---|---|
| **indexer detect: tx confirmed → webhook received** | 50 | 25 | 961 | 1393 | 1404 | 1404 | 869 |
| tx submitted → confirmed (client view) | 50 | 388 | 477 | 518 | 519 | 519 | 474 |
| tx submitted → webhook received | 50 | 540 | 1408 | 1792 | 1846 | 1846 | 1343 |

Indexer self-reported (`/metrics`, whole run incl. setup):

- `indexer_detect_latency_seconds` (block_time → processed; block_time has 1 s resolution) mean: 2726 ms over 1840 samples
- `indexer_webhook_delivery_seconds` mean: 0 ms over 100 samples

## Method

- "Confirmed" = the earliest of (a) the client's own WebSocket `signatureSubscribe` notification at `confirmed` (subscribed before sending; the same push path the indexer's `logsSubscribe` hint rides on) and (b) a shared 50 ms `getSignatureStatuses` poller. The outcome (ok / error code) always comes from the poller.
- Counts on the chain side come from `getSignatureStatuses(searchTransactionHistory)` over every submitted signature, the Sale account, every asset's Core owner and the payout balance, not from client-side bookkeeping.
- Webhook checks use the accepted POSTs recorded by the sink after the race started (deposit webhooks from setup are excluded).
- Single-machine numbers: validator, indexer, Postgres and 200 client tasks share one host, so absolute latencies are indicative only.

## Run-to-run variance and the ingest change (hand-written notes, not generated)

The tables above come from one run. Detect latency under this burst varies a lot between
runs: it depends on where the 50 winning transactions fall among about 1,700 failing ones.
All runs used the same machine and defaults (200 buyers, 50 assets, pool 5). Every run passed
all correctness checks.

| indexer build | runs | detect p50 (ms) | detect p95 (ms) |
|---|---|---|---|
| before the ingest change | 4 | 2118, 598, 1604, 924 (mean 1311) | 4256, 1461, 2628, 1632 (mean 2494) |
| after the ingest change (shipped) | 4 | 466, **961** (the run above), 1392, 1037 (mean 964) | 974, **1393** (the run above), 2669, 2110 (mean 1787) |

The ingest change (indexer/src/ingest.rs, indexer/src/store.rs) is described here as an
optimization, not a bug fix:
- failed signatures skip the `is_seen` round-trip;
- the `address_txs` insert and the cursor advance are now one statement.

It lowers the cost of a failed or already-seen signature from 6 to 4 Postgres round-trips and
still keeps one transaction per signature, as the contract requires. Measured over these runs
it gives a modest improvement, about 25–30% on the mean, inside overlapping ranges.

**Where the latency comes from.** In these runs each `buy` touched three watched addresses: the
escrow program, the collection and the payout. (`loadgen` now registers the Sale PDA instead of
the payout wallet; `buy` touches it too, so the count is still three.) Every transaction, including every failed race loser,
costs at least one Postgres transaction per watched address it touches. So during a burst of
about 300 tx/s, of which 97% fail, the backlog grows. Detect latency then grows with the
number of failed transactions queued ahead of a winner. With no load, detect latency is 10–50 ms
(scenario runs and the 20-buyer smoke run). With WebSocket hints off and a 1 s poll
(100 buyers, 25 assets), p50 was 453 ms.
