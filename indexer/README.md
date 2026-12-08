# timy-indexer

Chain indexer for SolTimy. The binding contract is
[`docs/ARCHITECTURE-rust.md` §2](../docs/ARCHITECTURE-rust.md#2-indexer-timy-indexer).

What it does:

- decodes **`timy_escrow` events** (`TicketPurchased` / `TicketDeposited` / `TicketWithdrawn`) from
  `Program data:` logs into `escrow_purchase` / `deposit` / `withdraw` webhooks (plus `reverted`
  if a confirmed tx is later dropped);
- keeps a **slot-versioned mpl-core ownership table** in Postgres (snapshot + per-tx refresh);
- pushes **HMAC-signed webhooks** to the server (`POST /internal/chain-events`) through a
  transactional outbox with retries;
- serves ownership/order reads over HTTP so the server does not need DAS or a GPA scan per request.

```
ChainSource (RPC | fake) ─▶ ingest (cursor backfill, oldest→newest) ─▶ decoder
      ▲                         │  one PG transaction per signature:
 WS logsSubscribe hints         │  tx_seen + chain_events + outbox + assets + cursor
                                ▼
                 finalizer (confirmed→finalized / reverted)
                 dispatcher (FOR UPDATE SKIP LOCKED, HMAC, backoff) ─▶ POST /internal/chain-events
                 axum API: /health /metrics /v1/watch /v1/assets … /v1/orders/:id/events
```

`getSignaturesForAddress` polling is the source of truth; WebSocket `logsSubscribe` only
triggers an earlier poll. Every processed signature is committed in one Postgres
transaction, so a crash at any point re-processes at most the signature in flight, and that
is a no-op.

## Run

Locally (Rust toolchain from the repo's `mise.toml`):

```sh
cp .env.example .env          # RPC/WS, DATABASE_URL, secrets, webhook URL
cargo run --release           # migrations in migrations/ are applied on start
# or, from the repo root:
make indexer
```

In Docker, next to the server and web app (`indexer` compose profile, adds Postgres 17):

```sh
make up-indexer               # INDEXER_URL=http://indexer:8790 docker compose --profile indexer up --build -d
curl localhost:8790/health
```

The image is built by the multi-stage [`Dockerfile`](./Dockerfile) (rust 1.100.1 → debian
slim, non-root, `HEALTHCHECK` on `/health`).

### Configuration (env, see [`.env.example`](./.env.example))

| variable | default | |
|---|---|---|
| `DATABASE_URL` | required | Postgres |
| `SERVER_WEBHOOK_URL` | required | full URL, `…/internal/chain-events` |
| `INDEXER_WEBHOOK_SECRET` | required, ≥ 16 chars | `x-timy-signature = hex(hmac_sha256(secret, raw_body))`; same value as the server |
| `INDEXER_API_TOKEN` | required, ≥ 16 chars | bearer for `POST /v1/watch` and `GET /v1/review`; same value as the server |
| `RPC_URL` | `http://127.0.0.1:8899` | JSON-RPC |
| `WS_URL` | unset (hints off) | PubSub; polling still covers everything without it |
| `ESCROW_PROGRAM_ID` | `8M89GNxqsGKevFWS1CfwsGgcq3iQnon28yKzajYRz8UV` | always watched |
| `LISTEN_ADDR` | `0.0.0.0:8790` | HTTP API |
| `POLL_INTERVAL_MS` | `5000` (min 100) | periodic poll of every watched address |
| `COMMITMENT` | `confirmed` | or `finalized` |
| `LOG_FORMAT` / `RUST_LOG` | `json` / `info` | `pretty` for local runs |

The server side needs `INDEXER_URL`, `INDEXER_API_TOKEN`, `INDEXER_WEBHOOK_SECRET`
(see `server/.env.example`). Without `INDEXER_URL` the server falls back to RPC/DAS.

SIGTERM / Ctrl-C: tasks stop taking new work, the signature / webhook batch in flight
completes (30 s grace), then the process exits.

### HTTP API

| route | |
|---|---|
| `GET /health` | `{ok, lastSlot, lagSlots}`; 503 if Postgres is unreachable |
| `GET /metrics` | Prometheus text |
| `POST /v1/watch` (bearer) | `{addresses?, collections?}` → starts watching (e.g. Sale PDAs; the escrow program is always watched), snapshots collections |
| `GET /v1/assets/:id` | `AssetDto` |
| `GET /v1/owners/:wallet/assets?collection=` | `{items: AssetDto[]}` |
| `GET /v1/collections/:c` | `{collection, watched, snapshotSlot}` — data is authoritative only when watched and snapshotted |
| `GET /v1/collections/:c/assets?owner=` | `{items: AssetDto[]}` |
| `GET /v1/orders/:orderId/events` | `{items: ChainEventDto[]}` |
| `GET /v1/review` (bearer) | signatures flagged `log_truncated`, `dead_letter: …`, `relanded_after_revert` |

## Layout

| module | role |
|---|---|
| `chain.rs` | `ChainSource` trait (+ `rpc.rs` JSON-RPC impl, `fake.rs` in-memory impl and tx builder) |
| `ingest.rs` | per-address cursor backfill, per-signature processing, ownership refresh, snapshots |
| `decoder/` | log-frame attribution (skips precompiles), Anchor event decoding, order-ref validation |
| `core_asset.rs` | mpl-core `AssetV1` / `CollectionV1` parser and memcmp bytes |
| `store.rs` + `migrations/` | Postgres schema and the atomic per-signature commit |
| `finalizer.rs` | `getSignatureStatuses` promotion; guarded revert (blockhash expired, tx gone) |
| `outbox.rs` | webhook dispatcher (`FOR UPDATE SKIP LOCKED`), HMAC signing, backoff |
| `hints.rs` | WS subscriptions with reconnect + jittered backoff |
| `api.rs`, `metrics.rs`, `app.rs` | HTTP, Prometheus, wiring + graceful shutdown |

## Test

```sh
cargo test                     # unit + decoder fixture tests; DB tests are listed as "ignored"

# DB-backed tests (idempotent reprocess, slot-monotonic upsert, SKIP LOCKED with 2 workers,
# revert/cancel, dead-letter, API, forward migrations). Each test creates and drops its own database.
docker run -d --name timy-pg-test -e POSTGRES_PASSWORD=postgres -p 55432:5432 postgres:17
TEST_DATABASE_URL=postgres://postgres:postgres@127.0.0.1:55432/postgres cargo test -- --include-ignored

# same thing from the repo root (starts/creates the container for you):
make indexer-test

cargo clippy --all-targets -- -D warnings && cargo fmt --check
```

A DB test started without `TEST_DATABASE_URL` fails instead of silently passing.

Fixtures in `tests/fixtures/`: `v0_lookup_table` (v0 tx with an address lookup table) and
`failed_tx` are verbatim `getTransaction` results captured from `solana-test-validator` 4.1.1;
`escrow_buy` / `escrow_deposit` use the same shape with `Program data:` logs built from the documented event layout. Real program
output is additionally decoded end-to-end by `e2e/` (scenario b and the load test).

The full-stack tests (real validator + both programs + this binary as a subprocess, including
`kill -9` crash recovery) live in [`../e2e`](../e2e/README.md): `make e2e`, `make loadtest`.
