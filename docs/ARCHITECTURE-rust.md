# SolTimy — Rust case: on-chain escrow + chain indexer

This document is the **binding contract** between the Rust components and the
TypeScript app. Byte layouts, seeds, event shapes and HTTP/webhook payloads
below must be implemented exactly; tests in each component assert them.

## Overview

Tickets are sold only through the non-custodial `timy_escrow` program: the buyer's `buy`
transaction pays the host and moves the Core NFT in one instruction. The server holds no
keypair and never signs. The indexer watches the chain and pushes HMAC-signed webhooks to
the server; the client-driven `/orders/:id/confirm` is the fallback when no indexer is
configured. Why it is built this way (the custodial MVP it replaced) is in
[`CASE-STUDY.md`](./CASE-STUDY.md).

```
           ┌──────────── Solana (devnet / test-validator) ─────────────┐
 host  ──tx──▶ timy_escrow::create_sale / deposit / withdraw           │
 buyer ──tx──▶ timy_escrow::buy ──CPI──▶ mpl-core TransferV1           │
           └───────────────┬───────────────────────────────────────────┘
                 WS logsSubscribe (hint) + getSignaturesForAddress (truth)
                           ▼
                ┌───────── indexer (Rust, tokio) ─────────┐
                │ sources → decoder → Postgres (tx-safe)   │
                │ ownership table (slot-versioned)         │
                │ outbox → webhook dispatcher (HMAC, retry)│
                │ axum HTTP API + /metrics                 │
                └──────┬───────────────────────────┬───────┘
          POST /internal/chain-events       GET /v1/...
                       ▼                           ▲
                server (Fastify/TS) ───────────────┘
```

## 1. Escrow program `timy_escrow`

- Location: `escrow/` (own Cargo workspace; Anchor via `anchor-lang` crate,
  built with `cargo build-sbf` — Anchor CLI not required).
- Program ID: **`8M89GNxqsGKevFWS1CfwsGgcq3iQnon28yKzajYRz8UV`**
  (keypair `escrow/keys/timy_escrow-keypair.json`, gitignored).
- mpl-core program: `CoREENxT6tW1HoK8ypY1SxRMZTcVPm7R94rH4PZNhX7d`
  (binary fixture `escrow/tests/fixtures/mpl_core.so`, dumped from mainnet).

### Accounts

`Sale` PDA, seeds `[b"sale", host, event_id]` (`host` = the host wallet pubkey,
`event_id: [u8;32] = sha256(utf8(server Event.id))`; new Event ids are UUIDs generated before
the insert, so the Sale PDA is known at creation). The host is part of the seeds so
that nobody can pre-create ("squat") the Sale of a host's event with a public Event.id.
Anchor account (8-byte discriminator) with fields in this order (borsh):

```
host: Pubkey
payout: Pubkey
collection: Pubkey
event_id: [u8; 32]
price_lamports: u64
max_per_wallet: u16      // 0 = unlimited
listed: u32              // deposited total
sold: u32
withdrawn: u32
paused: bool
bump: u8
```

The **Sale PDA itself is the Core owner** of deposited assets (signs CPIs via seeds).

`Receipt` PDA, seeds `[b"receipt", sale, buyer]`: `{ sale: Pubkey, buyer: Pubkey, count: u16, bump: u8 }`,
created `init_if_needed` in `buy`, payer = buyer.

### Instructions (Anchor discriminators = sha256("global:<name>")[..8])

| ix | signer | args | effect |
|---|---|---|---|
| `create_sale` | host | `event_id: [u8;32], price_lamports: u64, max_per_wallet: u16` | accounts: host, payout (unchecked, ≠ default pubkey), collection (mpl-core owned, key byte = CollectionV1, **update_authority == host**, no forbidden plugin), sale (init), system_program. Requires `price_lamports > 0 \|\| max_per_wallet >= 1` |
| `update_sale` | host | `price_lamports: Option<u64>, max_per_wallet: Option<u16>, paused: Option<bool>` | host-only; the *resulting* state must satisfy `price_lamports > 0 \|\| max_per_wallet >= 1` |
| `deposit` | host | — | requires asset in `sale.collection`, **asset owner == host** (no delegate-authorised deposits), no forbidden plugin on the asset or the collection. CPI TransferV1 asset host → sale PDA (authority = host). `listed += 1`. emits `TicketDeposited` |
| `buy` | buyer | `order_ref: [u8;32], max_price_lamports: u64` | requires !paused, **`price_lamports <= max_price_lamports`**, asset owner == sale PDA, asset in collection, receipt.count < max (if >0). System transfer `price_lamports` buyer → payout (skip if 0), CPI TransferV1 sale PDA → buyer (invoke_signed). `sold += 1`, `receipt.count += 1`. emits `TicketPurchased` |
| `withdraw` | host | — | CPI TransferV1 sale PDA → host. `withdrawn += 1`. emits `TicketWithdrawn` |

`order_ref` = utf8 bytes of the server `Order.id` (cuid), zero-padded to 32.
`max_price_lamports` = the price the buyer was quoted (server `intent.priceLamports`); the
host can change the price at any time, so `buy` never charges more than the quote.

**Forbidden plugins** (mpl-core plugin registry after the base account, see below):
`PermanentTransferDelegate` (7), `PermanentBurnDelegate` (8), `PermanentFreezeDelegate` (5)
— they let a non-owner move, burn or freeze every ticket *after* it was sold and cannot be
revoked — and any external plugin adapter that can veto lifecycle events
(`LifecycleHook` (0), `Oracle` (1), `LinkedLifecycleHook` (3), or any adapter with
non-empty `lifecycle_checks`). Checked on the collection in `create_sale` and `deposit`,
and on the asset in `deposit`. Owner-managed delegates (Freeze/Transfer/BurnDelegate) are
allowed: mpl-core resets them on transfer. Trust assumption that remains: the host stays
the collection's update authority and can still edit metadata or add data-only plugins.

mpl-core `TransferV1` (hand-encoded CPI, no mpl-core crate needed): data = `[14u8, 0u8]`
(discriminator 14, `compression_proof: None`), accounts in order:
`asset (w), collection (r, optional → pass program id if none), payer (w,s), authority (s, optional), new_owner (r), system_program (optional), log_wrapper (optional)`.
Optional accounts not provided are passed as the mpl-core program id itself.

Core account parsing (borsh, no discriminator prefix):
- AssetV1: `key: u8 (=1)`, `owner: Pubkey`, `update_authority: u8 tag (0 None, 1 Address, 2 Collection) + Pubkey (absent when tag=0)`, `name: String(u32 len)`, `uri: String`, `seq: Option<u64>`, then plugins.
- CollectionV1: `key: u8 (=5)`, `update_authority: Pubkey`, `name: String`, `uri: String`, `num_minted: u32`, `current_size: u32`, then plugins.
- Plugins (absent when the account ends right after the base): `PluginHeaderV1 { key: u8 (=3), plugin_registry_offset: u64 }`
  at the end of the base; at that offset `PluginRegistryV1 { key: u8 (=4), registry: Vec<RegistryRecord>, external_registry: Vec<ExternalRegistryRecord> }`
  with `RegistryRecord { plugin_type: u8, authority: PluginAuthority, offset: u64 }`,
  `ExternalRegistryRecord { plugin_type: u8, authority: PluginAuthority, lifecycle_checks: Option<Vec<(u8, u32)>>, offset: u64, data_offset: Option<u64>, data_len: Option<u64> }`,
  `PluginAuthority = None(0) | Owner(1) | UpdateAuthority(2) | Address(3, Pubkey)`. A malformed section ⇒ `InvalidAsset`/`InvalidCollection`.

### Errors (Anchor custom, 6000+ in order, append-only)
`Paused, WrongCollection, AssetNotInSale, NotHost, WalletLimitReached, InvalidCollection, InvalidAsset, MathOverflow,
PriceChanged (6008), FreeSaleNeedsLimit (6009), ForbiddenPlugin (6010), AssetNotOwnedByHost (6011)`

### Events (Anchor `emit!` → log line `Program data: <base64>`; disc = sha256("event:<Name>")[..8])

```
TicketPurchased { sale: Pubkey, event_id: [u8;32], asset: Pubkey, buyer: Pubkey,
                  payout: Pubkey, price_lamports: u64, order_ref: [u8;32], sold: u32 }
TicketDeposited { sale: Pubkey, asset: Pubkey, listed: u32 }
TicketWithdrawn { sale: Pubkey, asset: Pubkey, withdrawn: u32 }
```

## 2. Indexer `timy-indexer`

- Location: `indexer/` (own Cargo workspace). tokio, sqlx (Postgres), axum,
  reqwest, solana-client/pubsub. Config via env (see `indexer/.env.example`).
- **Sources** (behind a `ChainSource` trait so tests can inject):
  - *Truth*: per watched address, `getSignaturesForAddress` paged backwards to
    the stored cursor (`until`), processed oldest→newest. Watched = escrow
    program id (always) + addresses (e.g. Sale PDAs) and collections registered
    via `/v1/watch`.
  - *Hint*: WebSocket `logsSubscribe { mentions: [addr] }` triggers an
    immediate poll of that address (low latency); periodic poll covers WS gaps.
  - Ownership: initial `getProgramAccounts(mpl-core, memcmp update_authority =
    Collection(<c>))` snapshot + updates from decoded txs touching the collection
    (re-fetch touched assets with `getMultipleAccounts`, `context.slot`). Reads
    triggered by a tx pass `minContextSlot = tx.slot` and fail (retry next round,
    nothing committed) if the answering node is behind the tx; a completed
    snapshot records `watched_addresses.snapshot_slot`.
- **Decoder**: from a `getTransaction(json, maxSupportedTransactionVersion 0)` result:
  - `escrow_purchase` / `deposit` / `withdraw`: decode `Program data:` log lines
    emitted while `8M89…` is the executing program; verify discriminator.
    Log frames map to top-level instructions skipping precompiles (Ed25519,
    Secp256k1, Secp256r1), which execute without an `invoke [1]` line. If the
    escrow program is in the message and logs are truncated (`Log truncated`),
    the tx is committed without escrow events and flagged `review = 'log_truncated'`.
  - failed txs (`meta.err != null`) are recorded but never emitted.
- **Exactly-once into DB**: one Postgres transaction per processed signature:
  insert `tx_seen(signature PK)`, chain events (unique `(signature, ix_index)`),
  outbox rows, ownership upserts (`WHERE excluded.slot >= assets.slot`), cursor
  advance. Re-processing a signature is a no-op. A commit failing with a
  deterministic Postgres error (SQLSTATE class 22/23) is dead-lettered: `tx_seen`
  is written with `review = 'dead_letter: …'`, no events, and the cursor advances.
  A reverted signature that re-appears is flagged `review = 'relanded_after_revert'`.
  Flagged rows: `GET /v1/review` (bearer) and `indexer_tx_review_total{reason}`.
- **Commitment**: ingest at `confirmed`; a finalizer task promotes to
  `finalized` via `getSignatureStatuses` (successful txs only, keyset-paged until
  the queue is drained or a per-round budget is spent). A confirmed tx is
  declared dropped only if: status null, > 150 slots old, slot ≥ `minimumLedgerSlot`,
  `getTransaction` null, and its stored `recentBlockhash` is no longer valid
  (`isBlockhashValid == false`). Then, per event, under the original outbox row's
  lock: if the original webhook was already delivered a `reverted` event is
  enqueued; if not, the original is cancelled (`outbox.cancelled_at`) and the
  server hears about neither.
- **Outbox dispatcher**: `SELECT … FOR UPDATE SKIP LOCKED LIMIT n`, POST
  webhook, exponential backoff with `attempts`/`next_attempt_at`; delivered rows
  get `delivered_at`. Multiple indexer replicas are safe.
- **HTTP API** (axum, default `:8790`, bearer `INDEXER_API_TOKEN` on writes):
  - `GET /health` → `{ok, lastSlot, lagSlots}`
  - `GET /metrics` (Prometheus text): `indexer_tx_processed_total`, `indexer_events_emitted_total{kind}`
    (`kind` ∈ `escrow_purchase|deposit|withdraw|reverted`), `indexer_webhook_delivery_seconds` histogram,
    `indexer_webhook_attempts_total{result}`, `indexer_detect_latency_seconds` (block_time → processed),
    `indexer_outbox_pending`, `indexer_rpc_errors_total{op}`, `indexer_tx_review_total{reason}`
    (`reason` ∈ `log_truncated|dead_letter|relanded_after_revert`).
  - `POST /v1/watch` `{ addresses?: string[], collections?: string[] }`
  - `GET /v1/assets/:id` → `AssetDto`
  - `GET /v1/owners/:wallet/assets?collection=<c>` → `{ items: AssetDto[] }`
  - `GET /v1/collections/:c` → `{ collection, watched: boolean, snapshotSlot: number|null }`;
    indexer ownership data for `c` is authoritative only when `watched && snapshotSlot != null`.
  - `GET /v1/collections/:c/assets?owner=<w>` → `{ items: AssetDto[] }`
  - `GET /v1/review` (bearer) → `{ items: [{ signature, slot, review }] }`
  - `GET /v1/orders/:orderId/events` → `{ items: ChainEventDto[] }`
  - `AssetDto = { id, name, image: null, owner, collection, standard: "core", compressed: false, programmable: false, slot }`
    (superset of server `AssetInfo`).

### Webhook → server

`POST {SERVER_URL}/internal/chain-events`, header
`x-timy-signature: hex(hmac_sha256(INDEXER_WEBHOOK_SECRET, raw_body))`, body:

```json
{ "id": "<signature>:<ixIndex>", "kind": "escrow_purchase|deposit|withdraw|reverted",
  "slot": 123, "signature": "…", "commitment": "confirmed|finalized", "blockTime": 1700000000,
  "data": { … } }
```

- `escrow_purchase.data = { orderId, sale, eventIdHex, asset, buyer, payout, priceLamports }`
- `deposit/withdraw.data = { sale, asset }`
- `reverted.data = { originalId }`

Server must answer 2xx for duplicates (idempotent by `id`).

### Indexer wire details (as implemented in `indexer/`; precise where the above is silent)

- `ixIndex`: index of the top-level instruction during which the escrow program logged
  the event (a 2nd/3rd event in the same top-level ix gets `+1024·k`).
- u64 amounts are decimal strings (`escrow_purchase.priceLamports`).
  `escrow_purchase.orderId` is `null` if `order_ref` (trailing zeros stripped) is not a
  valid order id (`[A-Za-z0-9_-]{1,64}`; e.g. contains NUL or is not utf-8).
- Two events of one tx that would share an `ixIndex` get distinct ids (later one
  bumped by `+1024`), so a tx can never fail its commit on a duplicate id.
- `reverted`: `id = "<originalId>:reverted"`, `slot`/`signature`/`blockTime` of the
  original tx, `commitment: "finalized"` (the drop is final: blockhash expired).
- Each event is POSTed once, labelled with the commitment it was ingested at
  (`finalized` only if already finalized when first seen); later promotion to
  `finalized` is recorded in the DB / `GET /v1/orders/…` but not re-sent (same `id`).
- `SERVER_WEBHOOK_URL` is the full endpoint URL (`…/internal/chain-events`).
- `POST /v1/watch` → `{ ok: true, added: { addresses: string[], collections: string[] } }`
  (newly added only; re-registering is a no-op, but re-triggers the collection snapshot).
- `ChainEventDto = { id, kind, slot, signature, commitment, blockTime, data, reverted: boolean }`.
- Errors: `{ error: string }` with 400 (invalid pubkey/order id/body), 401 (bearer), 404 (asset).
  `GET /health` answers 503 when Postgres is unreachable; `lastSlot` = chain slot at the start
  of the last fully completed poll round, `lagSlots` = current slot − `lastSlot`.
- Assets whose account is closed / reset to `Uninitialized` (burn) are hidden from reads.

## 3. Server integration (TypeScript)

- env: `INDEXER_URL`, `INDEXER_API_TOKEN`, `INDEXER_WEBHOOK_SECRET`, `INDEXER_TIMEOUT_MS`,
  `ESCROW_PROGRAM_ID` (all optional; without `INDEXER_URL` the server uses RPC/DAS only and
  the webhook endpoint answers 503 without `INDEXER_WEBHOOK_SECRET`). The server holds no
  keypair.
- `lib/assets.ts`: when `INDEXER_URL` set, ownership reads go to the indexer only for
  collections whose `GET /v1/collections/:c` says `watched && snapshotSlot != null`;
  otherwise (and on error/timeout) RPC/DAS. Only Metaplex Core collections are accepted.
- `routes/internal.ts`: verify HMAC over the raw body (timing-safe), dedupe by `id`
  (`ProcessedChainEvent`, written only after the event was applied).
  - `escrow_purchase` → the Sale must belong to a known event with a matching `eventIdHex`;
    the Ticket is upserted (unique `nftMint`) and the matching order is set `fulfilled` with
    `buySig`, whatever its local state (an expired or cancelled reservation included: the
    on-chain buy already happened).
  - `deposit` / `withdraw` → recorded only (inventory is derived from chain ownership).
  - `reverted` → the original is marked `revertedAt`; an applied purchase keeps its order
    status and Ticket row, and the order gets `failReason = chain_reverted:<originalId>` for
    the host. A `reverted` whose original was never received is stored as a tombstone under
    the original id, so a late original is ignored.
  - a well-formed, correctly signed envelope of any other kind is answered 200 and recorded
    as `ignored:unsupported_kind`; a `kind` that is not a lowercase identifier gets 400.
    Unknown sale / no matching order → 200 `ignored:<reason>`; transient DB errors → 5xx
    (not recorded, so the indexer retries).
- Event creation: the collection must be a Core collection whose update authority is the
  host (400 `collection_not_controlled`). `Event.escrowSale` = Sale PDA
  (seeds `[b"sale", host, sha256(Event.id)]`), derived at creation; the host then signs
  `create_sale` in the web app. Orders answer 409 `sale_not_initialized` until it exists.
- `POST /events/:id/orders` → `{ order, escrow }`, `escrow = { mode: "escrow", programId,
  sale, asset, collection, payout, receipt, orderRef, orderRefEncoding: "hex", priceLamports,
  maxPriceLamports, instruction }` (`maxPriceLamports` = quoted on-chain price as a u64
  decimal string, already encoded in `instruction.data`). The client refuses to sign if the
  live Sale price differs from the price shown. Reservations are serialized per event by an
  in-process lock and expire after 15 min.
- The on-chain Sale must match the event (`event_id`, collection, host, payout) or orders
  answer 409 `sale_mismatch` (`sale_paused` when paused). A buyer's open pending order is
  reused (re-reserved if its asset is gone) instead of counting against `max_per_wallet`;
  free sales are limited to one ticket per wallet off-chain too.
- `POST /orders/:id/confirm { signature }` verifies the tx's `TicketPurchased` log (sale,
  buyer, order_ref) and applies it exactly like the webhook (fallback path, idempotent with it).
  `POST /orders/:id/cancel` (buyer, pending → `failed`/`cancelled`) releases the reservation
  after a failed buy. Order status: `pending | fulfilled | failed`.
- `PATCH /events/:id` may set `priceLamports` only to the price already on chain
  (409 `price_not_on_chain`; send `update_sale` first); `payoutWallet` is immutable
  (400 `payout_immutable`).
- Event create/update (and server start, for all live events) registers the Sale PDA
  (`addresses`) and the collection (`collections`) with `POST /v1/watch`, best effort.

## 4. Testing strategy

| layer | tool | what |
|---|---|---|
| escrow unit/integration | `litesvm` + real `mpl_core.so` | every ix happy path + every error, atomicity (failed CPI ⇒ no lamports moved), wallet limit, concurrent buyers of same asset, forbidden plugins, price protection; `layout.rs`: client crate vs Anchor program |
| indexer unit | `cargo test` | escrow log decoder (frame attribution, precompiles, truncated logs) on recorded tx JSON fixtures, Core account parser, HMAC, backoff, config |
| indexer DB | Postgres in Docker | idempotent reprocess, cursor resume, slot-monotonic upsert, SKIP LOCKED dispatcher with 2 workers, finalizer promote/revert/cancel, dead-letter, API, forward migrations |
| end-to-end | `solana-test-validator` + Postgres + indexer + webhook sink | escrow deposit/buy/withdraw → webhooks + ownership; indexer `kill -9` mid-stream → restart → no loss/no dup; finalization without re-send; TS↔Rust encoding cross-check |
| load | Rust bin `loadgen` | N buyers race for M assets through escrow: exactly M succeed, 0 double-sales; detect-latency p50/p99 |
| server | `tsx` script (`npm run test:chain-events -w server`) | webhook HMAC reject, duplicate/concurrent delivery idempotent, reverted (incl. before original), unsupported kinds, escrow order flow + `/confirm`, indexer-backed reads |
| web | `node --test` (`npm test -w web`) | escrow instruction builders and decoders; opt-in validator e2e and live devnet decode |
