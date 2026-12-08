# SolTimy — NFT-ticketed events on Solana

A Luma-style events platform where **every ticket is a Metaplex Core NFT** and tickets are
sold through a **non-custodial on-chain escrow**. A host links a Core collection they control
and deposits ticket NFTs into the event's `Sale` PDA. A buyer's single `buy` instruction pays
the host **and** transfers the NFT atomically, so "paid but not delivered" cannot happen and
the platform never holds a key or the inventory. **The platform never mints.** At the door
the host scans a rotating, signed QR that proves the attendee owns an unused ticket *right now*.

- **Network:** Solana Devnet or a local `solana-test-validator`
- **Stack:** React 18 + Vite + Tailwind · Fastify + Prisma/SQLite · `@phantom/react-sdk`
  wallet auth (SIWS) · Metaplex Core · Rust: Anchor program `timy_escrow`, `timy-indexer`
  (tokio, sqlx/Postgres, axum)

## Architecture

```
            ┌──────────── Solana (devnet / test-validator) ────────────┐
 host  ──tx──▶ timy_escrow::create_sale / deposit / withdraw / update_sale
 buyer ──tx──▶ timy_escrow::buy  (pay host + CPI mpl-core TransferV1, one ix)
            └──────────────┬───────────────────────────────────────────┘
                           │ getSignaturesForAddress (truth) + WS logsSubscribe (hint)
                           ▼
              indexer (Rust) ── Postgres: tx_seen, chain_events, outbox, ownership
                 │  POST /internal/chain-events (HMAC)        ▲ GET /v1/... (ownership)
                 ▼                                             │
  web (React) ──▶ server (Fastify, SQLite) ────────────────────┘
   builds + signs escrow txs in the wallet;  server is read-only on chain, holds no keypair
```

| component | what | docs |
|---|---|---|
| [`server/`](./server) | Fastify API: SIWS auth, events, profiles, uploads, token-gated details, escrow orders, check-in, `POST /internal/chain-events` webhook | [ARCHITECTURE-rust.md §3](./docs/ARCHITECTURE-rust.md#3-server-integration-typescript) |
| [`web/`](./web) | React app: create event, host Escrow panel (`create_sale`, deposit, withdraw, price/pause), buy dialog, My Tickets with rotating QR, scanner | — |
| [`escrow/`](./escrow) | `timy_escrow` Anchor program + `timy-escrow-client` crate + litesvm tests | [escrow/README.md](./escrow/README.md) |
| [`indexer/`](./indexer) | `timy-indexer`: decodes escrow events, slot-versioned ownership table, HMAC webhooks via a transactional outbox, finalizer/reverts | [indexer/README.md](./indexer/README.md) |
| [`e2e/`](./e2e) | full-stack tests on `solana-test-validator` (incl. `kill -9` crash recovery) and the `loadgen` buy race | [e2e/README.md](./e2e/README.md) |
| [`demo/`](./demo) | banners, avatars, brand and ticket art for demos | [demo/README.md](./demo/README.md) |

How the pieces fit:

- **Event creation:** the host links a Core collection whose update authority is their wallet
  (anything else → 400 `collection_not_controlled`). The server derives the Sale PDA
  `[b"sale", host, sha256(Event.id)]`; the host signs `create_sale` and deposits tickets
  from the event's **Escrow** panel. Inventory = Core assets owned by the Sale PDA, read live.
- **Sale:** `POST /events/:id/orders` reserves an asset (15-min TTL) and returns the `buy`
  instruction; the web app checks the live Sale price against the price shown, the buyer signs,
  and the chain does payment + delivery atomically. The server learns about it from the indexer
  webhook (`escrow_purchase`) or, as a fallback, from `/orders/:id/confirm`, which decodes the
  `TicketPurchased` log itself. Both paths are idempotent.
- **Token gating:** exact time, address and guest list unlock only for the host or a wallet that
  holds a collection NFT (indexer ownership table when synced, else DAS/RPC).
- **Check-in:** one wallet signature delegates a throwaway key; the QR rotates every 40 s.
  The scanner endpoint re-verifies the wallet→delegate cert, payload signature, 75 s freshness,
  **current** on-chain ownership and single use.
- pNFT / compressed NFTs are not supported (Core only).

Binding contract (byte layouts, seeds, events, HTTP/webhook payloads):
[`docs/ARCHITECTURE-rust.md`](./docs/ARCHITECTURE-rust.md). Load test report:
[`docs/loadtest-results.md`](./docs/loadtest-results.md). Case study (in Russian):
[`docs/CASE-STUDY.md`](./docs/CASE-STUDY.md).

## Quickstart

Prerequisites: Node 20+, yarn v1 (the lockfile is `yarn.lock`), Phantom. For the Rust parts:
the toolchain from `mise.toml` (Rust 1.100.1), `cargo-build-sbf`, the Solana CLI
(`solana-test-validator`) and Docker (Postgres).

```bash
yarn install                     # workspaces: server + web
make env db                      # server/.env + web/.env from the examples, SQLite migrate
```

### Option A — local validator (works today)

```bash
make escrow-build                # needs escrow/keys/timy_escrow-keypair.json (gitignored), see escrow/README.md
cd escrow && solana-test-validator --reset \
  --bpf-program 8M89GNxqsGKevFWS1CfwsGgcq3iQnon28yKzajYRz8UV target/deploy/timy_escrow.so \
  --bpf-program CoREENxT6tW1HoK8ypY1SxRMZTcVPm7R94rH4PZNhX7d tests/fixtures/mpl_core.so
```

In another shell, point the apps at it and seed a demo collection into your host wallet:

```bash
# server/.env: RPC_URL=http://127.0.0.1:8899    web/.env: VITE_RPC_URL=http://127.0.0.1:8899
RPC_URL=http://127.0.0.1:8899 make seed HOST=<YOUR_PHANTOM_ADDRESS> COUNT=8
make dev                         # server :8787 + web :5173
```

Switch Phantom to the local network (Settings → Developer Settings → Testnet Mode) and fund the host and buyer wallets with `solana airdrop 2 <addr> --url localhost`.

### Option B — Devnet

`timy_escrow` is **not deployed to Devnet yet** (mpl-core already is, at the same id). Deploying
it at `8M89…` needs the program keypair, which is not in the repo; with your own keypair you
must change `declare_id!` (`escrow/programs/timy-escrow/src/lib.rs`) and `PROGRAM_ID` in
`escrow/Makefile`, and set `ESCROW_PROGRAM_ID` (server, indexer) and `VITE_ESCROW_PROGRAM_ID`
(web). Deploy steps: [escrow/README.md](./escrow/README.md#run-locally). Then:

```bash
make seed HOST=<YOUR_PHANTOM_ADDRESS> [PAYER=~/.config/solana/id.json]   # ~0.02 SOL per asset
make dev
```

### Demo walkthrough

1. **Host:** connect Phantom → Sign-In-With-Solana → create an event with the seeded
   `collection` address → sign `create_sale` → **Escrow** panel: deposit the tickets.
2. **Participant** (second wallet / browser profile): the event page shows only the public
   teaser. **Buy** → one wallet signature → the NFT arrives in the same transaction.
3. The page unlocks: exact time, address, guest list and the **rotating ticket QR**.
4. **Host → Manage → Scanner:** scan the QR → admitted / already checked in / not a holder / expired.

### Seed tool

`server/scripts/seed-demo-collection.ts` (dev only; the app itself never mints) creates a Core
collection plus N assets **owned by `--host`** and hands the collection's update authority to
the host, which `create_sale` requires.

```bash
make seed HOST=<pubkey> [COUNT=8] [NAME="SolTimy Demo Tickets"] [PAYER=<keypair.json>]
# = npm run seed:collection -w server -- --host <pubkey> --count 8 --name "..." [--payer <file>]
```

The payer is `--payer`, else `$SEED_PAYER_KEYPAIR`, else `~/.config/solana/id.json`; it pays fees
and rent and is topped up from the faucet when low. The RPC is `$RPC_URL` (default devnet).
Assets get placeholder metadata URIs; the ticket art lives in [`demo/nft/`](./demo/nft).

### Running the indexer

The server works without the indexer (RPC/DAS reads, `/confirm` fallback). To run it:

```bash
# Docker: server + web + Postgres 17 + indexer (compose profile `indexer`)
make up-indexer                  # = INDEXER_URL=http://indexer:8790 docker compose --profile indexer up --build -d
curl localhost:8790/health
# against a validator on the host: INDEXER_RPC_URL=http://host.docker.internal:8899 \
#   INDEXER_WS_URL=ws://host.docker.internal:8900 make up-indexer

# or locally
make pg-test && docker exec timy-pg-test createdb -U postgres timy_indexer
cp indexer/.env.example indexer/.env && make indexer
# and in server/.env: INDEXER_URL=http://localhost:8790 + the same INDEXER_API_TOKEN / INDEXER_WEBHOOK_SECRET
```

## Make targets

| target | what |
|---|---|
| `make help` | list targets |
| `make install` | `yarn install --frozen-lockfile` for all workspaces |
| `make env` | create `server/.env` and `web/.env` from the examples |
| `make db` | create/migrate the SQLite DB (`npm run db:setup -w server`) |
| `make setup` | `install` + `env` + `db` |
| `make seed HOST=… [COUNT= NAME= PAYER=]` | mint a demo Core collection + assets to `HOST` |
| `make dev` / `make server` / `make web` | server + web / server only (:8787) / web only (:5173) |
| `make build` | type-check + build both apps |
| `make server-test` | hermetic server integration test (`npm run test:chain-events -w server`) |
| `make web-test` | web unit tests (`npm test -w web`) |
| `make db-reset` | drop and recreate the SQLite DB |
| `make clean` | remove build output, DB, uploads, node_modules |
| `make up` / `make up-fg` / `make down` / `make restart` / `make logs` / `make ps` | Docker stack (server + web) |
| `make docker-clean` | stop the stack and delete its data volume |
| `make up-indexer` / `make down-indexer` | Docker stack incl. Postgres + indexer (profile `indexer`) |
| `make escrow-build` | `cargo build-sbf` the program + program id check |
| `make escrow-test` | escrow unit + litesvm integration tests |
| `make pg-test` | start/create the test Postgres container `timy-pg-test` (`127.0.0.1:55432`) |
| `make indexer-test` | indexer unit + Postgres-backed tests |
| `make indexer-build` / `make indexer` | indexer release build / run locally (`indexer/.env`) |
| `make e2e` | validator + Postgres + indexer + webhook sink scenarios (~2.5 min) |
| `make loadtest` | escrow buy race via `loadgen` (`LOADGEN_ARGS=…`, `LOADTEST_OUT=…`) |
| `make rust-test` | `escrow-test` + `indexer-test` + `e2e` |

## Environment

`server/.env` ([example](./server/.env.example)) — the server holds no keypair:

| variable | default | |
|---|---|---|
| `RPC_URL` | `https://api.devnet.solana.com` | Sale account, buy-tx and Core reads |
| `DAS_RPC_URL` | unset | optional DAS endpoint (e.g. Helius devnet) for faster ownership reads |
| `SESSION_SECRET` | insecure dev default | JWT signing |
| `DATABASE_URL` | `file:./dev.db` | SQLite |
| `PORT` / `WEB_ORIGIN` / `UPLOAD_DIR` | `8787` / `http://localhost:5173` / `uploads` | |
| `ESCROW_PROGRAM_ID` | `8M89GNxqsGKevFWS1CfwsGgcq3iQnon28yKzajYRz8UV` | |
| `INDEXER_URL` | unset | enables indexer reads + watch registration |
| `INDEXER_API_TOKEN` | unset | bearer for `POST /v1/watch`; same value as the indexer |
| `INDEXER_WEBHOOK_SECRET` | unset | HMAC secret; unset → `/internal/chain-events` answers 503 |
| `INDEXER_TIMEOUT_MS` | `2500` | indexer call timeout before falling back to RPC/DAS |

`web/.env` ([example](./web/.env.example)): `VITE_API_BASE_URL`, `VITE_RPC_URL`,
`VITE_PHANTOM_APP_ID` (optional, from [phantom.com/portal](https://phantom.com/portal); enables
Google/Apple embedded wallets), `VITE_ESCROW_PROGRAM_ID` (optional, defaults to `8M89…`).

`indexer/.env`: see [indexer/README.md](./indexer/README.md#configuration-env-see-envexample).
Docker compose additionally reads `INDEXER_PG_PASSWORD`, `INDEXER_RPC_URL`, `INDEXER_WS_URL`,
`INDEXER_POLL_INTERVAL_MS` and `INDEXER_RUST_LOG`. Seed tool: `RPC_URL`, `SEED_PAYER_KEYPAIR`.

Never commit keypairs. `.env` files, `.keys/`, `escrow/keys/`, uploads and the DB are gitignored.

## Testing

| command | covers |
|---|---|
| `make server-test` | hermetic (temp SQLite, stub indexer, injected chain services): webhook HMAC, dedupe incl. concurrent deliveries, `escrow_purchase` / `deposit` / `withdraw` / `reverted` (incl. before its original), unsupported kinds, escrow event + order flow, `/confirm` log-decoding fallback, cancel/expiry, indexer-backed reads, byte-level escrow encodings |
| `make web-test` | escrow instruction builders and account/event decoders, utils. Opt-in: `ESCROW_E2E_RPC=http://127.0.0.1:8899` runs the builders against the real program on a validator; `LIVE_DEVNET=1` decodes real devnet Core accounts |
| `make escrow-test` | litesvm + real `mpl_core.so`: every instruction, every error code, atomicity, wallet limit, buyer races, forbidden plugins, price protection; client crate vs program layout |
| `make indexer-test` | decoder fixtures, Core parser, HMAC/backoff/config; Postgres: idempotent reprocess, cursor resume, slot-monotonic upserts, `SKIP LOCKED` dispatch, finalizer/revert/cancel, dead-letter, API, migrations |
| `make e2e` | real validator + indexer subprocess: deposit/buy/withdraw webhooks and ownership, failed tx emits nothing, `kill -9` crash recovery, finalization without re-send, TS↔Rust encoding cross-check |
| `make loadtest` | N buyers race for M tickets: exactly M sales, 0 double-sales, one webhook per sale, latency report |

`make indexer-test`, `make e2e` and `make loadtest` use the `timy-pg-test` Postgres on
`127.0.0.1:55432` (indexer tests: `PG_TEST_PORT=…` / `TEST_DATABASE_URL=…`; e2e and loadgen:
`E2E_PG_ADMIN_URL=…`).
