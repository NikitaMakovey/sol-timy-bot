# SolTimy — Rust case: on-chain escrow + chain indexer

This document is the **binding contract** between the Rust components and the
TypeScript app. Byte layouts, seeds, event shapes and HTTP/webhook payloads
below must be implemented exactly; tests in each component assert them.

## Why (problems in the TS MVP this solves)

| MVP behaviour (server/src) | Problem | Rust replacement |
|---|---|---|
| `lib/payment.ts` polls `getParsedTransaction` 4× using a signature the *client* sends | if the buyer closes the tab after paying, the order is never paid; RPC load scales with users | **indexer** detects memo payments itself and pushes a webhook |
| `lib/locks.ts` in-process mutex + two-step pay-then-transfer | cannot scale past 1 instance; "paid but sold out" → `refund_due`, manual refund | **escrow program**: payment and NFT transfer in ONE atomic instruction — no refunds possible |
| treasury hot key holds NFTs (`sellMode=treasury`) | custodial; key compromise = all inventory | escrow: NFTs held by a PDA, the platform holds **no key** |
| `host_signed` returns 501 | — | `sellMode = "escrow"` implemented end-to-end |
| ownership via DAS (external, paid) or full GPA scan per request | latency + vendor dependency | indexer keeps a slot-versioned ownership table in Postgres, O(1) reads |

```
           ┌──────────── Solana (devnet / test-validator) ─────────────┐
 buyer ──tx──▶ timy_escrow::buy ──CPI──▶ mpl-core TransferV1           │
 buyer ──tx──▶ System transfer + Memo(orderId)  (legacy treasury mode)  │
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
`event_id: [u8;32] = sha256(utf8(server Event.id))`). The host is part of the seeds so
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
    program id + payout wallets + collections registered via `/v1/watch`.
  - *Hint*: WebSocket `logsSubscribe { mentions: [addr] }` triggers an
    immediate poll of that address (low latency); periodic poll covers WS gaps.
  - Ownership: initial `getProgramAccounts(mpl-core, memcmp update_authority =
    Collection(<c>))` snapshot + updates from decoded txs touching the collection
    (re-fetch touched assets with `getMultipleAccounts`, `context.slot`). Reads
    triggered by a tx pass `minContextSlot = tx.slot` and fail (retry next round,
    nothing committed) if the answering node is behind the tx; a completed
    snapshot records `watched_addresses.snapshot_slot`.
- **Decoder**: from a `getTransaction(json, maxSupportedTransactionVersion 0)` result:
  - `payment`: a top-level SPL Memo ix (`MemoSq4gqABAXKb96qnH8TysNcWxMyWCqXgDLGmfcHr`
    or v1 `Memo1UhkJRfHyvLMcVucJwxXeuD728EqVDDwQDxFMNo`) whose text is an order id,
    plus System transfers to a watched payout wallet; sums lamports per payout.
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
  - `GET /metrics` (Prometheus text): `indexer_tx_processed_total`, `indexer_events_emitted_total{kind}`, `indexer_webhook_delivery_seconds` histogram, `indexer_detect_latency_seconds` (block_time → processed), `indexer_outbox_pending`.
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
{ "id": "<signature>:<ixIndex>", "kind": "payment|escrow_purchase|deposit|withdraw|reverted",
  "slot": 123, "signature": "…", "commitment": "confirmed|finalized", "blockTime": 1700000000,
  "data": { … } }
```

- `payment.data = { orderId, payer, payTo, lamports }` (lamports as string)
- `escrow_purchase.data = { orderId, sale, eventIdHex, asset, buyer, payout, priceLamports }`
- `deposit/withdraw.data = { sale, asset }`
- `reverted.data = { originalId }`

Server must answer 2xx for duplicates (idempotent by `id`).

### Indexer wire details (as implemented in `indexer/`; precise where the above is silent)

- `ixIndex`: `payment` → index of the first top-level System transfer to `payTo`
  (one event per watched payout in the tx); escrow events → index of the top-level
  instruction during which the escrow program logged the event (a 2nd/3rd event in the
  same top-level ix gets `+1024·k`).
- Memo rule: top-level memo text (trimmed) is an order id iff it matches
  `[A-Za-z0-9_-]{1,64}`; other memos are ignored. Two *distinct* order-id memos in one
  tx ⇒ ambiguous ⇒ no `payment`. Only top-level `Transfer`/`TransferWithSeed` count;
  `payer` = fee payer (account 0). Underpayment is reported as-is (server decides).
- u64 amounts are decimal strings: `payment.lamports` **and** `escrow_purchase.priceLamports`.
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

## 3. Server integration (TypeScript, minimal)

- env: `INDEXER_URL`, `INDEXER_API_TOKEN`, `INDEXER_WEBHOOK_SECRET`, `ESCROW_PROGRAM_ID`.
- `lib/assets.ts`: when `INDEXER_URL` set, ownership reads go to the indexer only for
  collections whose `GET /v1/collections/:c` says `watched && snapshotSlot != null`;
  otherwise (and on error) RPC/DAS. Host-inventory checks always use RPC.
- `reverted` whose original was never received is stored as a tombstone, so a late
  original with that id is ignored.
- `routes/internal.ts`: verify HMAC (timing-safe), dedupe by `id`; `payment` → mark pending order paid + fulfill (same as `/confirm`); `escrow_purchase` → order fulfilled + Ticket upsert (unique `nftMint`).
- `sellMode = "escrow"` replaces `host_signed`: `Event.escrowSale` (Sale PDA, seeds `[b"sale", host, event_id]`). Order creation returns `{ mode: "escrow", programId, sale, asset, orderRef, priceLamports, maxPriceLamports }` (`maxPriceLamports` = quoted on-chain price as a u64 decimal string, encoded into the `buy` ix); client builds the `buy` ix and refuses to sign if the live Sale price differs from the price shown; `/orders/:id/confirm` verifies the tx's `TicketPurchased` log as a fallback to the webhook.
- The on-chain Sale must match the event (`event_id`, collection, host, payout) or orders answer 409 `sale_mismatch`. A buyer's open pending order is reused (re-reserved if its asset is gone) instead of counting against `max_per_wallet`; `POST /orders/:id/cancel` (owner, escrow, pending → `failed`/`cancelled`) releases it after a failed buy.
- `PATCH /events/:id` on an escrow event may set `priceLamports` only to the price already on chain (409 `price_not_on_chain`; send `update_sale` first).
- Event create/update registers payout wallet, collection and sale with `/v1/watch`.

## 4. Testing strategy

| layer | tool | what |
|---|---|---|
| escrow unit/integration | `litesvm` + real `mpl_core.so` | every ix happy path + every error, atomicity (failed CPI ⇒ no lamports moved), wallet limit, concurrent buyers of same asset |
| indexer unit | `cargo test` | memo/system/log decoders on recorded tx JSON fixtures, Core account parser, HMAC, backoff |
| indexer DB | Postgres in Docker | idempotent reprocess, slot-monotonic upsert, SKIP LOCKED dispatcher with 2 workers |
| end-to-end | `solana-test-validator` + Postgres + indexer + webhook sink | memo payment → webhook; escrow buy → webhook + ownership; indexer `kill -9` mid-stream → restart → no loss/no dup |
| load | Rust bin `loadgen` | N buyers race for M assets through escrow: exactly M succeed, 0 double-sales; detect-latency p50/p99 |
| server | `tsx` script | webhook HMAC reject, duplicate delivery idempotent, escrow order flow |
