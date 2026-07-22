# NFT Events Platform on Solana — Implementation Prompt

> A refined, build-ready specification for a Luma-style events platform where every
> ticket is an NFT on Solana. Hand this document directly to an implementation agent
> (or use it as the team's north-star spec). Written for a hackathon MVP with a clear
> path to a Telegram Mini App.

---

## 1. One-line pitch

Build a Luma-style **NFT Events Platform on Solana** where **hosts** create offline
events backed by an **NFT collection they already own**, and **participants** buy a ticket
by acquiring one NFT from that collection. **The platform never mints** — hosts bring a
pre-existing collection (pass its Solana address at event creation), the platform reads
the available supply, and each sale **transfers** one existing NFT to the buyer. Auth is
wallet-based (like getgems.io). At the door, hosts scan a QR to cryptographically verify
the attendee owns a valid, unused ticket for that event.

## 2. Goals & non-goals

**Goals (MVP):**
- Wallet-based authentication + editable user profile.
- Event creation and discovery (banner, name, description, date/time, duration, location),
  where the host **links an existing NFT collection they own** by its Solana address.
- Read the collection's **available supply** = the event's ticket inventory/capacity.
- Ticket sale by **transferring** one existing NFT from the host's inventory to the buyer
  (primary sale). **No minting anywhere in the runtime.**
- Secure host-side check-in that proves the attendee both **owns** the ticket and is
  **physically present** (anti-screenshot fraud).
- Mobile-first React web app, structured for later port to a Telegram Mini App.

**Non-goals (out of scope for MVP, but do not architect them out):**
- **Minting** — the platform assumes collections already exist; it never creates NFTs at
  runtime. (A dev-only seed script may pre-create a *test* collection for the demo — see
  §8.1.)
- Ticket **resale between participants** / secondary marketplace (keep tickets
  transferable so this is possible later; do not build the market UI now). Note: the
  host→participant **primary sale** in §6.3 is in scope; participant→participant resale is not.
- Online/virtual events (offline only for now).
- Fiat payments / on-ramp (payment is on-chain SOL on Devnet).
- Complex org/team accounts (roles are per-event, not global).

## 3. Roles (per-event, not global)

Identity = a Solana wallet public key. There is no global "admin". Roles are contextual:

- **Host** — the wallet that created an event. Owns the event's NFT collection, can edit
  the event, view orders/inventory, and run the door scanner for that event.
- **Participant** — any wallet that buys/holds a ticket NFT for an event.

A single user can be a host for their own events and a participant for others.

## 4. Tech stack (recommended)

| Concern | Choice | Why |
|---|---|---|
| Framework | **React 18 + Vite + TypeScript** | Fast DX; SPA ports cleanly to a Telegram Mini App. |
| UI kit | **shadcn/ui + Tailwind CSS** | Recommended over a "Telegram wallet" clone: it is composable, fully themeable (apply a Telegram-like dark theme via CSS variables), renders great in a mobile webview, and is the fastest way to a polished UI. |
| Icons | lucide-react | Ships with shadcn. |
| Routing | React Router | Simple SPA routing. |
| Server state | TanStack Query | Caching, retries, optimistic updates. |
| Wallet + auth | **@phantom/react-sdk** (Phantom Connect) | Supports the Phantom **extension** (`injected`) AND **Google/Apple embedded wallets**. Embedded/social login is critical for the future Telegram Mini App, where browser extensions don't exist. |
| Auth session | **Sign-In With Solana (SIWS)** message signing | Prove wallet ownership → issue an app session (JWT/cookie). Mirrors getgems' connect-wallet UX. |
| NFT read + transfer | `@solana/web3.js` + `@solana/spl-token` (and/or Metaplex Umi for Core collections) | The platform **reads** collection membership/ownership and **transfers** existing NFTs on sale — it does **not** mint. Works for Token-Metadata and Core collections alike. |
| RPC / indexing | Solana Devnet RPC + a **DAS-capable RPC (e.g. Helius devnet)** | DAS API lets you enumerate a collection's supply/holders and query "does wallet X own an NFT in collection Y" for inventory + verification. |
| Metadata/image storage | N/A for tickets (NFTs already exist) | The host's collection already has metadata/images. Only the *event* banner is app-hosted (upload to backend/object storage). |
| Backend | **Node + Fastify (or Express) + TypeScript** | Reads collection supply/ownership via DAS, orchestrates the sale/transfer, verifies check-in signatures, stores off-chain data. Holds the **seller/treasury keypair only if using treasury-mediated sales** (§8) — never a mint authority. |
| Database | **PostgreSQL + Prisma** (SQLite ok for hackathon) | Off-chain event metadata, profiles, ticket requests, and the check-in log. |
| QR generate | `qrcode.react` | Rotating attendee QR. |
| QR scan | `@yudiel/react-qr-scanner` (or `html5-qrcode`) | Host camera scanner. |

**Why on-chain + off-chain hybrid:** the source of truth for *ownership* is the chain
(the NFT), but event content, requests, and check-in state live in the DB for speed and
UX. Verification always cross-checks the chain.

## 5. Data model (off-chain DB)

```
User            { wallet(PK), displayName, avatarUrl, bio, contact, createdAt }
Event           { id(PK), hostWallet(FK->User), title, description, bannerUrl,
                  startAt, durationMinutes, locationName, locationAddress,
                  lat?, lng?, priceLamports(0=free), payoutWallet,
                  collectionAddress, sellMode(treasury|host_signed),
                  status(draft|published|ended), createdAt }
Order           { id(PK), eventId(FK), buyerWallet(FK), status(pending|paid|
                  fulfilled|refunded|failed), paymentSig?, nftMint?, createdAt, closedAt? }
Ticket          { id(PK), eventId(FK), wallet(FK), nftMint(unique), acquiredAt,
                  checkedInAt?, checkedInBy? }
```

- **1 event → 1 host-owned NFT collection** (`collectionAddress`, provided at creation).
- **Inventory/capacity is derived, not stored**: query the collection's unsold supply held
  by the host/treasury via DAS. A sale creates a `Ticket` when an NFT is transferred to the buyer.
- **1 ticket → 1 existing NFT** that is a verified member of the event's collection. Door
  verification is a clean question: *does this wallet hold an unused NFT from this event's
  collection?*

## 6. Core user flows

### 6.1 Auth + profile (getgems-style)
1. User lands, clicks **Connect Wallet** → Phantom modal (`injected`, `google`, `apple`).
2. App requests a **SIWS** signature (`signMessage`) with a nonce.
3. Backend verifies the signature → creates/loads `User` → issues a session.
4. First-time users complete a profile (display name, avatar, bio). Editable later.

### 6.2 Host — create & manage event
1. **Create Event** form: banner upload, title, description, start date/time, duration,
   location (name + address; optional map pin), price (SOL, 0 = free), `payoutWallet`, and
   the **existing NFT collection address** the host owns (this is the ticket inventory).
2. On submit, backend **verifies the collection**: it exists on Devnet, the host wallet
   controls/holds it, and it reads the **available supply** (unsold NFTs held by the
   host/treasury via DAS) → shown as remaining ticket inventory. No minting occurs.
3. Choose a **sale mode** (see §8): `treasury` (host deposits inventory to a
   backend-controlled seller wallet for automated sales — recommended for the demo) or
   `host_signed` (host signs each transfer).
4. Host dashboard: live inventory (sold vs remaining), orders, and check-in count.

### 6.3 Participant — buy a ticket (transfer, not mint)
1. Browse/search published events; open event detail page. The **public teaser** shows
   name, date, duration, banner, and collection name; **exact time, precise location, and
   the participant list are gated** and unlock only for holders (see §6.5).
2. Click **Buy ticket** (or **Get ticket** if free). If sold out (inventory = 0), disable.
3. **Payment:** participant pays `priceLamports` SOL to `payoutWallet` via
   `signAndSendTransaction`; backend records an `Order` and confirms the payment signature.
4. **Fulfillment (transfer, no mint):** backend selects one unsold NFT from the event's
   collection inventory and **transfers** it to the buyer's wallet (from the treasury in
   `treasury` mode, or by prompting the host to sign in `host_signed` mode). On success it
   writes a `Ticket` (`nftMint`) and marks the `Order` fulfilled.
5. Ticket appears in **My Tickets** and in the buyer's Phantom wallet.

> **Atomicity caveat:** payment and NFT transfer are two steps and not atomic (embedded
> wallets only support `signAndSendTransaction`, so a co-signed atomic swap is impractical
> here). Mitigate with idempotent orders + retry/refund on transfer failure. A production
> hardening path is an on-chain escrow/marketplace program.

### 6.4 Door check-in (the security-critical flow)
See §7 — use the **rotating signed QR** design, not a static NFT-address QR.

### 6.5 Token-gated access (the "Flow Pitch" layer)
This is the browse/access layer and is **separate from, not a replacement for, the door
check-in in §6.4/§7**. Token-gating proves *current ownership*; it does **not** prove
physical presence and cannot stop one NFT being passed between wallets at the door.

1. Event links are **public** with teaser info (name, date, duration, photo, collection
   name).
2. On **Connect Wallet**, run a live ownership check via the **DAS API**: does the wallet
   hold any NFT from this event's collection?
3. **No holding →** show a **Buy ticket** CTA that routes to the sale/transfer flow (§6.3).
   Tickets come from the host's **existing inventory** — the platform transfers, never mints.
4. **Holds a ticket →** unlock gated content: **exact time, precise location, participant
   list, and the attendee's own ticket QR**. For privacy, prefer attendee counts / opt-in
   display names over raw wallet addresses in the participant list.

## 7. Check-in design (anti-fraud) — REQUIRED

A static QR containing the ticket's NFT address is **insecure**: anyone can screenshot
and reuse it. Use a **challenge/response with a wallet signature + on-chain ownership check**.

**Recommended: attendee presents a rotating, signed QR.**
1. In **My Tickets**, the participant app generates a QR encoding a payload signed by the
   participant's wallet (`signMessage`):
   `{ eventId, nftMint, wallet, issuedAt, nonce }`.
2. The QR **rotates every ~30–60s** (fresh `issuedAt`/`nonce`) so a screenshot goes stale.
3. Host **Scanner** reads the QR and sends the payload to the backend, which verifies:
   - signature is valid for `wallet` and payload is **recent** (within TTL);
   - `wallet` currently **owns an NFT** whose collection == the event's `collectionAddress`
     (checked live via DAS/RPC);
   - that ticket has **not already been checked in** (DB `checkedInAt` is null).
4. On success: set `checkedInAt`/`checkedInBy`, show a green ✓ with the attendee's name/
   avatar. (Optionally freeze/flag the NFT server-side to block reuse — stretch.)

**Result states the scanner must show:** ✅ valid & admitted · ⚠️ already checked in ·
❌ not a ticket holder for this event · ⌛ QR expired (ask attendee to refresh).

*(Alternative if attendee cameras are preferred: host displays a challenge QR, attendee
scans and signs it. Same verification. The rotating-attendee-QR flow is smoother at a door.)*

## 8. On-chain notes — sale/transfer model (no minting)
The platform **reads** and **transfers** existing NFTs; it never mints. Support any
standard collection the host owns (Metaplex Token-Metadata or Core). Two sale modes:

- **`treasury` (recommended for the demo):** before/at event creation the host **deposits**
  the event's ticket NFTs into a backend-controlled **seller/treasury wallet**. On a
  confirmed payment, the backend transfers one NFT from the treasury to the buyer in a
  single server-signed transaction. Enables fully automated sales; the treasury key is a
  transfer key, **not a mint authority**, and holds only tickets deposited for the event.
- **`host_signed`:** inventory stays in the host's wallet; each sale prompts the host to
  sign the transfer (`signAndSendTransaction`). No treasury custody, but requires the host
  online per sale.

Other notes:
- **Inventory** = count of unsold NFTs of the collection currently held by the
  host/treasury, read via **DAS** (`getAssetsByGroup` on the collection, filter by owner).
- Tickets stay **transferable** (enables future participant resale). Do not make them soulbound.
- Payment is **on-chain SOL** to `payoutWallet`; verify the payment signature server-side
  before fulfilling. Use idempotent `Order`s so a retry never double-transfers.
- Fund test wallets with devnet SOL via `solana airdrop`.

### 8.1 Dev-only demo collection (not part of the runtime)
The app never mints, but for the **demo** you need a real collection to point at. Provide a
**one-off dev script** (e.g. `scripts/seed-demo-collection.ts` using Metaplex Umi, or the
Metaplex/Sugar CLI) that creates a small test collection + N ticket NFTs on Devnet and
prints the `collectionAddress`. Run it once, then paste that address into the Create Event
form. Keep this script clearly separated from the application code paths.

## 9. Telegram Mini App readiness (future, but design for it now)
- Build a **mobile-first responsive SPA**; avoid desktop-only interactions.
- Prefer the **Google/Apple embedded wallet** auth path as the default, because Telegram
  webviews have no browser extension. Keep `injected` (extension) as a desktop-web option.
- Isolate any platform-specific glue (Telegram `WebApp` SDK, deep links) behind a thin
  adapter module so the core app stays platform-agnostic.
- Keep bundle size lean and camera/QR usage webview-friendly.

## 10. Screens (MVP)
- **Auth / Connect** (+ first-run profile setup)
- **Event feed** (list/search of published events)
- **Event detail** (banner, public teaser, gated content, **Buy ticket** CTA + remaining inventory)
- **Create / edit event** (host; link collection address, price, payout wallet, sale mode)
- **Host dashboard** (inventory sold/remaining, orders, check-in count)
- **My tickets** (NFT ticket card + rotating QR)
- **Scanner** (host camera + verification result)
- **Profile** (view/edit)

## 11. Suggested milestones (MVP → stretch)
0. **M0 — Demo data:** run the dev seed script (§8.1) to create a test collection + ticket
   NFTs on Devnet; note the `collectionAddress`.
1. **M1 — Foundations:** Vite+React+TS, Tailwind+shadcn, routing, Phantom provider, SIWS
   auth, profile CRUD, backend + DB skeleton.
2. **M2 — Events:** create/list/detail, banner upload, **link + verify collection address**,
   read available inventory via DAS, public teaser vs gated content.
3. **M3 — Sale/transfer:** SOL payment → order → **transfer an existing NFT** to the buyer
   (treasury mode), My Tickets view. **No minting.**
4. **M4 — Check-in:** rotating signed QR (participant) + host scanner + backend verify +
   check-in log with all result states.
5. **Stretch:** on-chain used/freeze flag, waitlist, `host_signed` sale mode, escrow-program
   atomic sale, participant resale, Telegram Mini App wrapper.

## 12. Environment & config
- **Network:** Solana **Devnet** (`https://api.devnet.solana.com`); use a DAS RPC (Helius
  devnet) for ownership queries.
- **.env (backend):** `RPC_URL`, `DAS_RPC_URL`, `TREASURY_SECRET` (base58/JSON of the
  seller/transfer keypair — **only for `treasury` sale mode**; store as a secret, never
  commit; it is a transfer key, not a mint authority), `DATABASE_URL`, `SESSION_SECRET`.
- **.env (frontend):** `VITE_PHANTOM_APP_ID` (from phantom.com/portal), `VITE_RPC_URL`,
  `VITE_API_BASE_URL`. Allowlist the app + redirect URLs in the Phantom Portal.

> ⚠️ **Security note about the keypair you shared:** the seed phrase in the original
> message is now compromised (it was pasted in plaintext). Use that keypair only as a
> throwaway devnet identity, and generate a **fresh** keypair
> (`solana-keygen new -o treasury.json`) for any treasury/seller wallet. Never commit
> keypairs or seed phrases; load them from a secret/env var.

## 13. Definition of done (MVP)
- A host can connect a wallet, set up a profile, and publish an offline event by **linking
  an existing Devnet collection address**, with available inventory read from chain.
- A participant can connect, pay SOL, and **receive an existing NFT ticket transferred**
  from the host's inventory (no minting), visible in Phantom and in-app.
- A host can open the scanner and, by scanning a participant's rotating QR, correctly
  admit valid holders and reject reused/expired/non-holder QRs.
- UI is clean, mobile-first (shadcn), and the codebase is structured for a Telegram Mini
  App port.

---

## Appendix A — "Flow Pitch" validation & reconciliation

The team proposed a simpler token-gating flow. It is **valid as the access/discovery
layer** and folded into §6.5, but it does **not** replace the offline door check-in that
the original brief marked mandatory. Step-by-step:

| Flow-pitch step | Verdict | Reconciliation |
|---|---|---|
| **1. Create event + pass existing NFT collection address (host already owns it)** | ✅ Core model. **No minting.** | Host links the collection address; backend verifies host ownership/control and reads available supply as inventory (§6.2, §8). |
| **2. Share link with name, date, duration, photo, collection name** | ✅ Good. Nice public-teaser idea. | Adopted as the **public teaser**; exact time + location + participant list are holder-gated (§6.5). |
| **3a. Connect wallet → ownership check** | ✅ Standard token-gating via DAS. | Implemented in §6.5 step 2. |
| **3b. No NFT → sell one from the collection** | ✅ Confirmed as **transfer, not mint**. ⚠️ needs a sale mechanism. | Pay SOL → backend transfers one unsold NFT from inventory (treasury or host-signed). Two-step, non-atomic — use idempotent orders + refund on failure (§6.3, §8). |
| **3c. Has NFT → reveal participant list + exact time** | ✅ Good gate, ⚠️ privacy. | Adopted (§6.5 step 4). Prefer counts / opt-in names over raw wallets. |
| **(missing) Offline door check-in** | ❌ **Gap vs original brief.** | Token-gating ≠ at-the-door validation: it can't prove physical presence and can't stop one NFT being passed between wallets. Keep the rotating signed-QR check-in + check-in log (§6.4/§7) for offline events. |
| **(clarified) Demo collection** | ✅ Pre-created for the demo. | A dev-only seed script creates a test collection on Devnet (§8.1); the app runtime never mints. |

**Net:** ship the flow pitch as the access layer **plus** the §7 check-in as the door
layer. Together they cover both "who may enter" (ownership) and "this person, this ticket,
once" (presence + single-use).
