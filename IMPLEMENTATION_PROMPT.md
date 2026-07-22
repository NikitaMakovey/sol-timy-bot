# NFT Events Platform on Solana — Implementation Prompt

> A refined, build-ready specification for a Luma-style events platform where every
> ticket is an NFT on Solana. Hand this document directly to an implementation agent
> (or use it as the team's north-star spec). Written for a hackathon MVP with a clear
> path to a Telegram Mini App.

---

## 1. One-line pitch

Build a Luma-style **NFT Events Platform on Solana** where **hosts** create offline
events and **participants** claim tickets that are minted as NFTs on Solana Devnet.
Auth is wallet-based (like getgems.io). At the door, hosts scan a QR to cryptographically
verify the attendee owns a valid, unused ticket for that event.

## 2. Goals & non-goals

**Goals (MVP):**
- Wallet-based authentication + editable user profile.
- Event creation and discovery (banner, name, description, date/time, duration, location).
- Ticket issuance as an NFT minted to the participant's wallet upon (approved) request.
- Secure host-side check-in that proves the attendee both **owns** the ticket and is
  **physically present** (anti-screenshot fraud).
- Mobile-first React web app, structured for later port to a Telegram Mini App.

**Non-goals (out of scope for MVP, but do not architect them out):**
- Ticket resale / secondary marketplace (leave the NFT freely transferable so this is
  possible later; do not build the market UI now).
- Online/virtual events (offline only for now).
- Fiat payments / on-ramp.
- Complex org/team accounts (roles are per-event, not global).

## 3. Roles (per-event, not global)

Identity = a Solana wallet public key. There is no global "admin". Roles are contextual:

- **Host** — the wallet that created an event. Can edit the event, view/approve requests,
  and run the door scanner for that event.
- **Participant** — any wallet that requests/holds a ticket for an event.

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
| NFT standard | **Metaplex Core** (`@metaplex-foundation/mpl-core`) via Umi | Single-account NFTs; cheap and simple. Each event = a Core **Collection**; each ticket = an **Asset** in that collection. (See §8 for the compressed-NFT scale path.) |
| RPC / indexing | Solana Devnet RPC + a **DAS-capable RPC (e.g. Helius devnet)** | DAS API lets you query "which NFTs does this wallet own in collection X" for verification. |
| Metadata/image storage | Irys/Arweave **or** the backend serving JSON+images | NFT metadata needs a public URI. For a hackathon, backend-hosted JSON is acceptable; Arweave/IPFS is the production path. |
| Backend | **Node + Fastify (or Express) + TypeScript** | Holds the platform mint-authority keypair, mints tickets, verifies check-in signatures, stores off-chain data. |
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
                  lat?, lng?, capacity?, priceLamports(0=free),
                  requireApproval(bool), collectionMint, status(draft|published|ended),
                  createdAt }
TicketRequest   { id(PK), eventId(FK), wallet(FK), status(pending|approved|rejected|minted),
                  createdAt, decidedAt? }
Ticket          { id(PK), eventId(FK), wallet(FK), assetMint(unique), metadataUri,
                  mintedAt, checkedInAt?, checkedInBy? }
```

- **1 event → 1 Metaplex Core Collection** (`collectionMint`).
- **1 ticket → 1 Core Asset** that is a member of the event's collection. This makes
  door verification a clean question: *does this wallet hold an unused Asset in this
  event's Collection?*

## 6. Core user flows

### 6.1 Auth + profile (getgems-style)
1. User lands, clicks **Connect Wallet** → Phantom modal (`injected`, `google`, `apple`).
2. App requests a **SIWS** signature (`signMessage`) with a nonce.
3. Backend verifies the signature → creates/loads `User` → issues a session.
4. First-time users complete a profile (display name, avatar, bio). Editable later.

### 6.2 Host — create & manage event
1. **Create Event** form: banner upload, title, description, start date/time, duration,
   location (name + address; optional map pin), capacity, free/paid, `requireApproval`,
   and the **NFT collection** — either create a new platform-managed collection
   (recommended) or **link an existing collection address the host controls** (see §6.5).
2. On publish, backend creates the event's **Core Collection** (authority = platform
   keypair) and stores metadata — or verifies the linked collection's update authority.
3. Host dashboard: list of requests, approve/reject, live check-in count.

### 6.3 Participant — get a ticket
1. Browse/search published events; open event detail page. The **public teaser** shows
   name, date, duration, banner, and collection name; **exact time, precise location, and
   the participant list are gated** and unlock only for holders (see §6.5).
2. Click **Request to attend** (or **Get ticket** / **Buy** if open/free).
3. If `requireApproval`: request goes to `pending`; host approves → mint. Else: mint now.
4. **Mint**: backend mints a Core **Asset** into the event's collection to the
   participant's wallet. Metadata includes event name, banner image, start time, a unique
   ticket id, holder wallet, and a `status: valid` attribute.
5. Ticket appears in **My Tickets** and in the user's Phantom wallet.

### 6.4 Door check-in (the security-critical flow)
See §7 — use the **rotating signed QR** design, not a static mint-address QR.

### 6.5 Token-gated access (the "Flow Pitch" layer)
This is the browse/access layer and is **separate from, not a replacement for, the door
check-in in §6.4/§7**. Token-gating proves *current ownership*; it does **not** prove
physical presence and cannot stop one NFT being passed between wallets at the door.

1. Event links are **public** with teaser info (name, date, duration, photo, collection
   name).
2. On **Connect Wallet**, run a live ownership check via the **DAS API**: does the wallet
   hold any Asset in this event's collection?
3. **No holding →** show a **Get / Buy ticket** CTA that routes to the mint/purchase flow
   (§6.3). "Buy" relocates minting; it does not remove it — pick a source: a
   **platform-managed mint page** (controlled price/supply, recommended) or an external
   marketplace when a linked collection is used.
4. **Holds a ticket →** unlock gated content: **exact time, precise location, participant
   list, and the attendee's own ticket QR**. For privacy, prefer attendee counts / opt-in
   display names over raw wallet addresses in the participant list.

## 7. Check-in design (anti-fraud) — REQUIRED

A static QR containing the ticket's mint address is **insecure**: anyone can screenshot
and reuse it. Use a **challenge/response with a wallet signature + on-chain ownership check**.

**Recommended: attendee presents a rotating, signed QR.**
1. In **My Tickets**, the participant app generates a QR encoding a payload signed by the
   participant's wallet (`signMessage`):
   `{ eventId, assetMint, wallet, issuedAt, nonce }`.
2. The QR **rotates every ~30–60s** (fresh `issuedAt`/`nonce`) so a screenshot goes stale.
3. Host **Scanner** reads the QR and sends the payload to the backend, which verifies:
   - signature is valid for `wallet` and payload is **recent** (within TTL);
   - `wallet` currently **owns an Asset** whose collection == the event's `collectionMint`
     (checked live via DAS/RPC);
   - that ticket has **not already been checked in** (DB `checkedInAt` is null).
4. On success: set `checkedInAt`/`checkedInBy`, show a green ✓ with the attendee's name/
   avatar. Optionally flip the on-chain attribute to `status: used` (stretch).

**Result states the scanner must show:** ✅ valid & admitted · ⚠️ already checked in ·
❌ not a ticket holder for this event · ⌛ QR expired (ask attendee to refresh).

*(Alternative if attendee cameras are preferred: host displays a challenge QR, attendee
scans and signs it. Same verification. The rotating-attendee-QR flow is smoother at a door.)*

## 8. On-chain notes & the scale path
- Use **Metaplex Core** for the MVP (simplest, cheapest single-account NFTs).
- Each ticket is transferable (enables future resale). Do **not** make tickets soulbound.
- **Scale path:** if an event needs thousands of cheap tickets, switch tickets to
  **compressed NFTs (Metaplex Bubblegum)** — same collection concept, read via DAS. Keep
  the minting behind a service interface so this swap is localized.
- Minting is done server-side by the **platform mint-authority keypair** (never ship a
  keypair to the client). Fund it with devnet SOL via `solana airdrop`.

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
- **Event detail** (banner, info, request/get ticket CTA)
- **Create / edit event** (host)
- **Host dashboard** (requests, approvals, check-in count)
- **My tickets** (NFT ticket card + rotating QR)
- **Scanner** (host camera + verification result)
- **Profile** (view/edit)

## 11. Suggested milestones (MVP → stretch)
1. **M1 — Foundations:** Vite+React+TS, Tailwind+shadcn, routing, Phantom provider, SIWS
   auth, profile CRUD, backend + DB skeleton.
2. **M2 — Events:** create/list/detail, banner upload, per-event Core Collection creation.
3. **M3 — Ticketing:** request/approval flow, server-side Core Asset mint to participant,
   My Tickets view.
4. **M4 — Check-in:** rotating signed QR (participant) + host scanner + backend verify +
   check-in log with all result states.
5. **Stretch:** on-chain `used` flag, capacity/waitlist, resale/transfer, compressed-NFT
   ticketing, Telegram Mini App wrapper.

## 12. Environment & config
- **Network:** Solana **Devnet** (`https://api.devnet.solana.com`); use a DAS RPC (Helius
  devnet) for ownership queries.
- **.env (backend):** `RPC_URL`, `DAS_RPC_URL`, `MINT_AUTHORITY_SECRET` (base58/JSON of a
  keypair — store as a secret, never commit), `DATABASE_URL`, `SESSION_SECRET`.
- **.env (frontend):** `VITE_PHANTOM_APP_ID` (from phantom.com/portal), `VITE_RPC_URL`,
  `VITE_API_BASE_URL`. Allowlist the app + redirect URLs in the Phantom Portal.

> ⚠️ **Security note about the keypair you shared:** the seed phrase in the original
> message is now compromised (it was pasted in plaintext). Use that keypair only as a
> throwaway devnet identity, and generate a **fresh** keypair
> (`solana-keygen new -o mint-authority.json`) for the platform mint authority. Never
> commit keypairs or seed phrases; load them from a secret/env var.

## 13. Definition of done (MVP)
- A host can connect a wallet, set up a profile, and publish an offline event.
- A participant can connect, request a ticket, and (after approval if required) receive a
  real NFT ticket on Devnet, visible in Phantom and in-app.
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
| **1. Create event + specify NFT collection address** | ✅ Consistent (`event → collection`). | Support two modes: platform-created collection (recommended) **or** link an existing collection **the host provably controls** (verify update authority — don't let a host gate on someone else's collection). See §6.2/§6.5. |
| **2. Share link with name, date, duration, photo, collection name** | ✅ Good. Nice public-teaser idea. | Adopted as the **public teaser**; exact time + location + participant list are holder-gated (§6.5). |
| **3a. Connect wallet → ownership check** | ✅ Standard token-gating via DAS. | Implemented in §6.5 step 2. |
| **3b. No NFT → redirect to buy** | ⚠️ Underspecified. "Buy" **relocates** minting, it doesn't remove it. | Route to the mint/purchase flow (§6.3). Choose a source: platform mint page (controlled price/supply) vs external marketplace for linked collections. |
| **3c. Has NFT → reveal participant list + exact time** | ✅ Good gate, ⚠️ privacy. | Adopted (§6.5 step 4). Prefer counts / opt-in names over raw wallets. |
| **(missing) Offline door check-in** | ❌ **Gap vs original brief.** | Token-gating ≠ at-the-door validation: it can't prove physical presence and can't stop one NFT being passed between wallets. Keep the rotating signed-QR check-in + check-in log (§6.4/§7) for offline events. |

**Net:** ship the flow pitch as the access layer **plus** the §7 check-in as the door
layer. Together they cover both "who may enter" (ownership) and "this person, this ticket,
once" (presence + single-use).
