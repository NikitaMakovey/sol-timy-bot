# World Cup Party — Test NFT Collection (Solana Devnet)

A dev-only seed script that creates the **"World Cup Party"** test collection on
**Solana Devnet** and mints a set of themed **soccer-ball NFTs** into it. Built
with [Metaplex Umi](https://developers.metaplex.com/umi) + the Token Metadata
program. Art + metadata are uploaded to Arweave via the Irys **devnet** node, so
everything is free (paid with airdropped devnet SOL).

This satisfies §8.1 ("dev-only demo collection") of the NFT Events Platform spec:
run it once, then paste the printed `collectionAddress` into the app's Create
Event form.

> ⚠️ **Test only.** Everything runs on Devnet with throwaway keys. These NFTs have
> no real-world value. Never use the generated wallet on mainnet.

## The collection

**World Cup Party** — 6 unique soccer balls, each its own NFT with traits
(`Edition`, `Team`, `Color`, `Vibe`, `Rarity`):

| # | Ball | Team | Rarity | Art |
|---|------|------|--------|-----|
| 1 | Classic Telstar | Neutral | Common | `assets/images/classic-ball.png` |
| 2 | Golden Trophy | Champions | Legendary | `assets/images/golden-trophy-ball.png` |
| 3 | Samba | Brazil | Rare | `assets/images/samba-ball.png` |
| 4 | Albiceleste | Argentina | Rare | `assets/images/albiceleste-ball.png` |
| 5 | Neon Disco | Neutral | Epic | `assets/images/neon-disco-ball.png` |
| 6 | Fireball | Neutral | Epic | `assets/images/flame-ball.png` |

The designs were generated for this collection and live in `assets/images/`.
Edit `src/config.ts` to change names, descriptions, traits, or add more balls.

## Prerequisites

- Node.js 18+ (uses ESM + native `fetch`).
- No Solana CLI required — the script can generate and fund a wallet for you.

## Setup

```bash
cd world-cup-party-nft
npm install
cp .env.example .env      # optional; sensible defaults are built in
```

## Run it

```bash
# 1. Create a throwaway devnet wallet (writes .wallet.json, git-ignored)
npm run keygen

# 2. Fund it with devnet SOL (retry if the faucet rate-limits you,
#    or use https://faucet.solana.com with the printed address)
npm run airdrop

# 3. Create the collection + mint all the soccer balls
npm run seed

# 4. (optional) Confirm every NFT is a verified member of the collection
npm run inspect

# 5. Deposit the collection's NFTs into the SolTimy treasury so the app can
#    sell them as tickets (transfers only — the platform never mints).
npm run deposit
```

### Depositing tickets into the SolTimy treasury

The events app sells `treasury`-mode tickets by transferring NFTs **out of the
treasury wallet**, so the collection's NFTs must live there first. `npm run
deposit` transfers every NFT the source wallet holds that is a *verified member*
of the target collection into the treasury:

```bash
# Defaults: the "World Cup Party" collection → the treasury from
# ../server/.keys/treasury.json. The source wallet is loaded exactly like the
# other scripts (WALLET_SECRET_KEY env var, or .wallet.json).
npm run deposit

npm run deposit -- --dry-run                # list what WOULD move, send nothing
npm run deposit -- --collection <mint>      # a different collection
npm run deposit -- --to <treasury_pubkey>   # a different destination wallet
```

It scans the source wallet over a plain RPC (no DAS key required) and skips
anything that isn't a verified member of the collection. After it runs, the
NFTs show up as live inventory on the event's host dashboard.

The seed script will:

1. Upload each ball image to Arweave (Irys devnet).
2. Upload a Token Metadata JSON for the collection and every ball.
3. Create the **collection NFT** (`World Cup Party`).
4. Mint **one NFT per ball** and **verify** each as a member of the collection.
5. Write all mint addresses + explorer links to `collection-output.json` and
   print the collection address.

### Bring your own wallet

Instead of `npm run keygen`, set a secret key in `.env`:

```env
# base58 string or a JSON array like [12,34,...] (solana-keygen format)
WALLET_SECRET_KEY=your_devnet_secret_key
```

## Output

After a successful run you'll get something like:

```
=== Done ===
Collection address: 7Xh...abc
Minted 6 soccer-ball NFTs.
Details written to collection-output.json
```

`collection-output.json` (git-ignored) contains the authority wallet, the
collection mint, and every NFT mint with its metadata/image URIs and Solana
Explorer (devnet) links. View any address at
`https://explorer.solana.com/address/<MINT>?cluster=devnet`.

## Live example (already minted on Devnet)

This collection has been seeded once on Devnet as a reference. All six balls are
verified members of the collection:

- **Collection `World Cup Party`:** [`DUsRBh3KfQcgcL1GcYaCWVYeabpR5gMdayshF3wwmB3e`](https://explorer.solana.com/address/DUsRBh3KfQcgcL1GcYaCWVYeabpR5gMdayshF3wwmB3e?cluster=devnet)

| # | Ball | Mint |
|---|------|------|
| 1 | Classic Telstar | [`EnJu67XtXmcz19PWdET9FHW5rW1jT46ebBkJ6Ati3jcp`](https://explorer.solana.com/address/EnJu67XtXmcz19PWdET9FHW5rW1jT46ebBkJ6Ati3jcp?cluster=devnet) |
| 2 | Golden Trophy | [`AuaqhWzUKuo1HsqjpzZEQZ5R9anu8FPBiz9EqvWSrptR`](https://explorer.solana.com/address/AuaqhWzUKuo1HsqjpzZEQZ5R9anu8FPBiz9EqvWSrptR?cluster=devnet) |
| 3 | Samba | [`6vZQeBqkSGqAunZYzmmB9LFuiXghbq2CY2UaSpUbGMhr`](https://explorer.solana.com/address/6vZQeBqkSGqAunZYzmmB9LFuiXghbq2CY2UaSpUbGMhr?cluster=devnet) |
| 4 | Albiceleste | [`GWoGKHtu4CVNWQaQA6dWyc5XS1MzSS4r6mbS9jCb9u7w`](https://explorer.solana.com/address/GWoGKHtu4CVNWQaQA6dWyc5XS1MzSS4r6mbS9jCb9u7w?cluster=devnet) |
| 5 | Neon Disco | [`H1GiM2cpYFBpxxR96JwzNWQP4kCadpycdfBK49s6ZmMK`](https://explorer.solana.com/address/H1GiM2cpYFBpxxR96JwzNWQP4kCadpycdfBK49s6ZmMK?cluster=devnet) |
| 6 | Fireball | [`FZr3eaVejRbbpmEausMtTHDipRfxHm1cMLkYgMgYpAER`](https://explorer.solana.com/address/FZr3eaVejRbbpmEausMtTHDipRfxHm1cMLkYgMgYpAER?cluster=devnet) |

Re-running `npm run seed` creates a fresh, independent collection with new mints.

## Viewing the NFTs (with images)

These are **Devnet** NFTs, so the big marketplaces won't show them:

- **Magic Eden / Tensor — no.** They index **mainnet** only; devnet NFTs never
  appear there. This is expected for a test collection.

Use a devnet-aware viewer instead:

1. **Phantom wallet (most market-like).** Turn on **Settings → Developer
   Settings → Testnet Mode → Solana Devnet**. Any ball held by that wallet shows
   in the **Collectibles** tab with its image. Either import the seed wallet
   (`.wallet.json`) or transfer a ball to your own wallet.
2. **Solana Explorer:** open `https://explorer.solana.com/address/<MINT>?cluster=devnet`
   → the **Metadata** tab renders the JSON and image.
3. **Solscan:** `https://solscan.io/token/<MINT>?cluster=devnet`.
4. **The raw image:** open the `imageUri` from `collection-output.json` in a
   browser.

### Important: image/metadata hosting gateway

Uploads go to the Irys **devnet** node. The Umi uploader returns
`https://arweave.net/<id>` URLs, but **arweave.net does not serve Irys _devnet_
uploads** — only `https://devnet.irys.xyz/<id>` does. The seed script therefore
rewrites all image + metadata URLs to the devnet gateway (`toGatewayUri` in
`src/lib.ts`) so they render in Explorer and wallets.

⚠️ **Devnet Irys storage is temporary** (it is purged periodically), so these
test images are not permanent. For a permanent test collection whose images
never disappear, point `IRYS_ADDRESS` at the Irys **mainnet** node
(`https://node1.irys.xyz`) — that funds uploads with a small amount of real SOL
and yields permanent `arweave.net` URLs. The script auto-detects the gateway
from `IRYS_ADDRESS`, so no code change is needed.

## Project layout

```
world-cup-party-nft/
├─ assets/images/          # the 6 generated soccer-ball designs (PNG)
├─ src/
│  ├─ config.ts            # collection + ball definitions (names, traits)
│  ├─ lib.ts               # wallet loading, Umi setup, airdrop helpers
│  ├─ keygen.ts            # create/inspect the throwaway devnet wallet
│  ├─ airdrop.ts           # top up the wallet with devnet SOL
│  ├─ seed-collection.ts   # main: upload + create collection + mint + verify
│  └─ inspect.ts           # confirm on-chain collection membership
├─ .env.example
└─ package.json
```

## Notes & troubleshooting

- **Airdrop rate limits:** the public devnet faucet is frequently rate-limited.
  If `npm run airdrop` fails, fund the printed address at
  <https://faucet.solana.com> and re-run `npm run seed`.
- **Transient RPC errors / retries:** the public devnet RPC is load-balanced
  across nodes with slightly inconsistent state, so a transaction that depends on
  a just-created account can briefly fail with errors like `custom program error:
  0x39` ("Incorrect account owner"). The seed script confirms the collection at
  `finalized` commitment and retries dependent transactions with backoff, so
  these clear on their own — you may just see a few `attempt N/6 failed` warnings.
- **Standard, transferable NFTs:** these use Metaplex Token Metadata (compatible
  with the events platform's DAS reads and NFT transfers). They are not
  soulbound.
- **Re-running:** each run creates a brand-new collection + mints. Delete
  `collection-output.json` if you want a clean record.
