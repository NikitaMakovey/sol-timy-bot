# SolTimy — NFT-ticketed events on Solana

A Luma-style events platform where **every ticket is an NFT**. Hosts link an NFT
collection **they already own**; buying a ticket **transfers** one existing NFT from that
collection to the buyer — **the platform never mints**. At the door, the host scans a
rotating, cryptographically signed QR that proves the attendee owns a valid, unused
ticket *right now*. Full spec: [`IMPLEMENTATION_PROMPT.md`](./IMPLEMENTATION_PROMPT.md).

- **Network:** Solana Devnet
- **Stack:** React 18 + Vite + Tailwind (mobile-first, Telegram Mini App-ready) ·
  Fastify + Prisma/SQLite · `@phantom/react-sdk` wallet auth (SIWS) · Metaplex Core +
  DAS for chain reads · treasury-mediated NFT transfers

## Quickstart

```bash
npm install

# 1. Database (SQLite, zero setup)
npm run db:setup -w server            # already run if server/prisma/dev.db exists

# 2. Seed a demo collection on Devnet (dev-only; the app itself never mints).
#    Needs ~0.2 devnet SOL on the seed payer — grab some at https://faucet.solana.com
#    --host = YOUR Phantom wallet address, so the app recognizes you as the collection owner.
npm run seed:collection -- --host <YOUR_PHANTOM_ADDRESS> --count 8

# 3. Run both apps (server :8787, web :5173)
npm run dev
```

Then open http://localhost:5173, connect Phantom (**set Phantom to Devnet**: Settings →
Developer Settings → Testnet Mode), create an event and paste the `collectionAddress`
printed by the seed script.

> Env defaults work out of the box (`server/.env` is created from `.env.example`).
> `DAS_RPC_URL` (Helius devnet key) is **optional** — without it the app reads Core
> collections via direct RPC scans; with it, Token-Metadata collections work too.

## Demo walkthrough

1. **Host:** Connect wallet → auto Sign-In-With-Solana → create event, link the seeded
   collection. Inventory (unsold NFTs in the treasury) is read live from chain.
2. **Participant** (second wallet/browser profile): the event page shows only the public
   teaser (day, duration, city). Buy the ticket — pay SOL (with an order-id memo), the
   backend verifies the payment on-chain and **transfers** an existing NFT to you.
3. The page unlocks: exact time, precise address, guest list, and your **rotating ticket
   QR** (one wallet signature activates it; it then refreshes every 40 s so screenshots die).
4. **Host → Manage → Scanner:** scan the QR. The backend verifies the signature chain,
   freshness, **live on-chain ownership**, and single-use — then shows
   ✅ admitted / ⚠️ already checked in / ❌ not a holder / ⌛ expired.

## Scripts

| Command | What it does |
|---|---|
| `npm run dev` | server + web in watch mode |
| `npm run db:setup` | create/migrate the SQLite DB |
| `npm run seed:collection -- --host <pubkey>` | dev-only: mint a demo Core collection + tickets into the treasury on Devnet |
| `npm run e2e -w server` | full end-to-end test against a running server: SIWS, gating, real Devnet NFT transfer, every check-in state |
| `npx tsx scripts/local-smoke.ts` (in `server/`) | quick API smoke test, no funded wallets needed |

## How the pieces fit (spec §-refs)

- **No minting (§8):** the runtime only *reads* collections and *transfers* existing
  NFTs. The treasury keypair (`server/.keys/treasury.json`) is a transfer key that holds
  deposited ticket NFTs — never a mint authority.
- **Sale (§6.3):** order reserves a specific NFT → buyer pays SOL to the host's payout
  wallet with the order id in a Memo → server verifies the tx → transfers the NFT.
  Payment/delivery are two steps; orders are idempotent, delivery is retryable, and a
  paid-but-sold-out order is flagged `refund_due` for the host.
- **Token gating (§6.5):** exact time/address/guest list unlock only when the connected
  wallet holds a collection NFT (checked live via DAS or Core account scan).
- **Check-in (§7):** one wallet signature delegates a throwaway key for the event; the QR
  rotates every 40 s signed by that key. The scanner endpoint re-verifies wallet→delegate
  cert, payload signature, 75 s freshness, **current** on-chain ownership, and the
  one-time-use flag. Screenshots, replays, and borrowed NFTs all fail.
- **`host_signed` sale mode (§8):** modeled in the DB, returns `501` at purchase — listed
  as a stretch goal in §11.
- **pNFT / compressed NFTs:** detected and excluded from sellable inventory (transfer
  support is a production hardening item).

## Rust: on-chain escrow + chain indexer

Two Rust components replace the MVP's weakest parts (client-reported payments, two-step
pay-then-transfer, custodial treasury key, per-request DAS/GPA ownership reads):

| component | what | docs |
|---|---|---|
| [`escrow/`](./escrow) | `timy_escrow` Anchor program: `buy` pays the host **and** transfers the Core NFT in one atomic instruction; inventory is held by a PDA | [escrow/README.md](./escrow/README.md) |
| [`indexer/`](./indexer) | `timy-indexer` (tokio, sqlx/Postgres, axum): detects memo payments + escrow events, slot-versioned ownership table, HMAC webhooks via a transactional outbox | [indexer/README.md](./indexer/README.md) |
| [`e2e/`](./e2e) | full-stack tests on `solana-test-validator` (incl. `kill -9` crash recovery) and the `loadgen` race | [e2e/README.md](./e2e/README.md) |

- Binding contract (byte layouts, seeds, events, HTTP/webhook payloads): [`docs/ARCHITECTURE-rust.md`](./docs/ARCHITECTURE-rust.md)
- Load test report: [`docs/loadtest-results.md`](./docs/loadtest-results.md)
- Case study (in Russian): [`docs/CASE-STUDY.md`](./docs/CASE-STUDY.md)

```bash
make escrow-build     # cargo build-sbf + program id check
make escrow-test      # litesvm tests against the real mpl_core.so
make indexer-test     # unit + Postgres-backed tests (starts the timy-pg-test container)
make e2e              # validator + Postgres + indexer + webhook sink (~2.5 min)
make loadtest         # escrow buy race; LOADGEN_ARGS="--buyers 60 --assets 15" LOADTEST_OUT=...
make indexer          # run the indexer locally (indexer/.env)
make up-indexer       # Docker: server + web + Postgres + indexer (compose profile `indexer`)
```

Rust toolchain comes from `mise.toml` (1.100.1); the escrow build also needs
`cargo-build-sbf` and the Solana CLI (`solana-test-validator` for e2e). The previous
`make e2e` (TS API end-to-end against Devnet) is now `make server-e2e`.

## Environment

`server/.env` — `RPC_URL`, `DAS_RPC_URL?`, `TREASURY_SECRET` or `TREASURY_KEYPAIR_PATH`,
`SESSION_SECRET`, `DATABASE_URL`, `PORT`, `WEB_ORIGIN`, `UPLOAD_DIR`; optional indexer
wiring `INDEXER_URL`, `INDEXER_API_TOKEN`, `INDEXER_WEBHOOK_SECRET`, `ESCROW_PROGRAM_ID`
(unset `INDEXER_URL` → RPC/DAS as before).
`indexer/.env` — see [`indexer/.env.example`](./indexer/.env.example).
`web/.env` — `VITE_API_BASE_URL`, `VITE_RPC_URL`, `VITE_PHANTOM_APP_ID?` (from
[phantom.com/portal](https://phantom.com/portal); enables Google/Apple embedded wallets —
required later for the Telegram Mini App, optional for the extension-based demo).

Never commit real keypairs. `.keys/`, `.env`, uploads and the DB are gitignored.
