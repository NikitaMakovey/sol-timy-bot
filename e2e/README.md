# timy-e2e — end-to-end + load tests

Own Cargo workspace. It runs the real stack together and checks the cross-component
promises in `docs/ARCHITECTURE-rust.md` (§4 "end-to-end" and "load"):

| piece | how it runs |
|---|---|
| chain | `solana-test-validator --reset --quiet` on ports 18899 (RPC), 18900 (WS), 19900 (faucet) and 18001–18102 (gossip/dynamic), with `escrow/target/deploy/timy_escrow.so` and `escrow/tests/fixtures/mpl_core.so` preloaded |
| Postgres | the `timy-pg-test` Docker container on `127.0.0.1:55432`; each run creates a fresh database `timy_e2e_<label>_<ms>_<rand>` and drops it when the run passes |
| indexer | the real `indexer/target/release/timy-indexer` binary as a **subprocess** (so the crash test can `SIGKILL` it), configured only through its env vars |
| server webhook | an in-process axum sink that checks `x-timy-signature` (HMAC-SHA256 of the raw body), records each delivery with its arrival `Instant`, and can answer 503 on demand |
| client side | `timy-escrow-client` (path dependency) for PDAs, `ix::*` builders and event decoding; mpl-core `CreateCollectionV1`/`CreateV1` are hand-encoded |

The indexer is not linked as a library: crash recovery must be tested with a real
`kill -9`, and the subprocess has to be configured exactly the way production configures it.

## Prerequisites

```sh
cd escrow  && make build                    # target/deploy/timy_escrow.so (+ program id check)
cd indexer && cargo build --release         # target/release/timy-indexer
docker start timy-pg-test 2>/dev/null || docker run -d --name timy-pg-test -e POSTGRES_PASSWORD=postgres -p 55432:5432 postgres:17
yarn install --frozen-lockfile              # repo root; only for the TS cross-checks (tsx)
```

`solana-test-validator` must be on `PATH` (tested with 4.1.1). Rust comes from the repo's `mise.toml`.

## Running

```sh
cd e2e
cargo test                                   # hermetic: unit tests + offline TS↔Rust cross-check
cargo test -- --include-ignored --nocapture  # + the 3 full-stack scenarios (~2.5 min, run one after another)
cargo test --test e2e c_crash -- --ignored   # a single scenario
cargo run --release --bin loadgen            # load test → ../docs/loadtest-results.md
cargo run --release --bin loadgen -- --buyers 100 --assets 25 --pool 3 --no-ws --out /tmp/r.md
```

Environment overrides:

| variable | default |
|---|---|
| `E2E_WORK_DIR` (ledgers, `validator.log`, `indexer*.log`) | `e2e/target/e2e-work` |
| `E2E_RPC_PORT` (other ports are offsets of it) | `18899` |
| `E2E_PG_ADMIN_URL` | `postgres://postgres:postgres@127.0.0.1:55432/postgres` |
| `INDEXER_BIN` | `indexer/target/release/timy-indexer` |
| `TIMY_ESCROW_SO` | `escrow/target/deploy/timy_escrow.so` |
| `E2E_INDEXER_LOG` (indexer `RUST_LOG`) | `info,timy_indexer=debug` |

The scenarios share the fixed validator ports, so they hold a process-wide async lock and
run one at a time even under the default parallel test runner.

## Scenarios (`tests/e2e.rs`, `#[ignore]` by default)

| test | checks |
|---|---|
| `b_escrow_flow` | collection + 3 assets, `create_sale`, the Sale PDA + collection registered through `/v1/watch` (re-registering is a no-op) and the collection snapshot, then 3 `deposit` webhooks (`<sig>:0..2`; the first POST gets a 503 and its retry carries the byte-identical body), then `buy` gives an `escrow_purchase` with `{orderId,sale,eventIdHex,asset,buyer,payout,priceLamports}`. On chain: owner, payout delta, Sale counters and receipt are correct. The indexer reports the new owner via `GET /v1/assets/:id`, `GET /v1/owners/:buyer/assets[?collection]` and `/v1/collections/:c/assets?owner=`. A doomed buy (skip preflight, `AssetNotInSale` 6002) lands, is stored as `tx_seen.failed`, and emits nothing. `withdraw` gives a `withdraw` webhook and ownership goes back to the host. Every id is accepted exactly once with a valid HMAC, the outbox is drained, `GET /v1/orders/:id/events` returns the purchase (and nothing for the failed buy's order), and `/metrics` counts 3 `deposit`, 1 `escrow_purchase`, 1 `withdraw`. **TS cross-check on real chain data:** the server and web helpers decode the live Sale account and the buy tx's `TicketPurchased` log exactly as the Rust client does, and build identical instructions. |
| `c_crash_recovery` | A sale with 25 deposited tickets; one buyer streams 15 `buy`s. After 3 `escrow_purchase` webhooks the next POST is held open (never answered) and the indexer is `SIGKILL`ed while that delivery is in flight and the buyer is still sending; 10 more buys land while it is down, then it restarts on the same DB. Result: every purchase is delivered, the accepted id set is exactly the 25 deposit ids plus the expected `<sig>:0` purchase ids, each order id (with its asset and buyer) appears under exactly one id, the held POST is redelivered byte-identically and accepted, any other redelivery is byte-identical too (at-least-once; the server dedupes by id), `Sale.sold == 25`, `chain_events` has 25 purchases + 25 deposits and the outbox is empty. Then a graceful SIGTERM restart re-sends nothing. |
| `d_finalization` | One deposit + one `buy`. The purchase webhook is POSTed once as `confirmed`. The finalizer then promotes it (`tx_seen`/`chain_events.commitment = finalized`, `finalized_at`, and `GET /v1/orders/:id/events` reports `finalized`) **without** a second POST (exactly two POSTs in total: deposit + purchase), as the contract's wire details require. A second indexer with a fresh DB that first sees the buy after it is final labels it `finalized`, and every other envelope field is identical. `/health` lag is small. |

`reverted` (a confirmed tx later dropped) cannot be produced on a single-node test validator,
because it never forks. It is covered by the indexer's DB tests (`indexer/tests/db_ingest.rs`).

## Reconciliation (`tests/cross_client.rs`, runs by default)

`e2e/ts/cross-check.ts` (run through the repo's `tsx`) calls `server/src/lib/escrow.ts` and
`web/src/lib/escrow.ts` and compares the results with `escrow/client` (which
escrow/tests/tests/layout.rs checks against the Anchor program). Compared: event_id, Sale and
Receipt PDAs, order_ref, and for `buy` (server + web), `create_sale`, `update_sale`, `deposit` and
`withdraw` (web): program id, account order, signer/writable flags and data bytes. Inputs are
cuid-like ids, a 32-byte order id and non-ASCII UTF-8. The test is skipped with a notice when
`node_modules` is not installed.

## Load test (`src/bin/loadgen.rs`)

Defaults: 200 buyers, 50 assets, `max_per_wallet = 1`, price 0.01 SOL. Each buyer repeatedly
picks a random asset from the first `--pool` (5) unsold assets and sends `buy` with
`skip_preflight`, so the losing transactions really land and fail with 6002. Checks (exit
code 1 if any fails):

- exactly M successful transactions (from `getSignatureStatuses` with history)
- `Sale.sold == listed == M`
- M distinct asset owners, all of them racing buyers
- each winning signature's (asset, buyer) matches the owner on chain
- each winner's receipt `count == 1`
- payout delta == M·price
- exactly M `escrow_purchase` webhooks, one per winning signature, none for failed ones, payload matching the tx, every HMAC valid
- indexer ownership == chain ownership

Detect latency is measured from "tx confirmed" to "webhook received". "Confirmed" is the
earliest of the client's own WebSocket `signatureSubscribe` (opened before sending) and a 50 ms
status poller. The report also gives submit→confirmed and submit→webhook, and prints a
markdown report (default `docs/loadtest-results.md`).
