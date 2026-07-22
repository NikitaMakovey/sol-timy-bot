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
```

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

- **Collection `World Cup Party`:** [`463mqN9MUhXMzroNESMQnHLnACz6UYM4cwWb5u6bRPje`](https://explorer.solana.com/address/463mqN9MUhXMzroNESMQnHLnACz6UYM4cwWb5u6bRPje?cluster=devnet)

| # | Ball | Mint |
|---|------|------|
| 1 | Classic Telstar | [`EbAKRAjzu2fGJqPUTG9Ge7HbEFg4Y8diYUYkXL2bgnjz`](https://explorer.solana.com/address/EbAKRAjzu2fGJqPUTG9Ge7HbEFg4Y8diYUYkXL2bgnjz?cluster=devnet) |
| 2 | Golden Trophy | [`E4ZyTURqjWN3N9j3wE3FM6gnrWzG2319bECkVaCEfJru`](https://explorer.solana.com/address/E4ZyTURqjWN3N9j3wE3FM6gnrWzG2319bECkVaCEfJru?cluster=devnet) |
| 3 | Samba | [`HojUmBwYyfkEZbNHxVK7B9mViFB7Gd1yrtHWWDFuz6xV`](https://explorer.solana.com/address/HojUmBwYyfkEZbNHxVK7B9mViFB7Gd1yrtHWWDFuz6xV?cluster=devnet) |
| 4 | Albiceleste | [`8QiqvYzpuaVbriyqif3i1zueRRjaLsXY9Bobx27AFssB`](https://explorer.solana.com/address/8QiqvYzpuaVbriyqif3i1zueRRjaLsXY9Bobx27AFssB?cluster=devnet) |
| 5 | Neon Disco | [`ERJaaVariG7iYfGB9fEaJWKsa9rcEcdkKxGAi1cy79UN`](https://explorer.solana.com/address/ERJaaVariG7iYfGB9fEaJWKsa9rcEcdkKxGAi1cy79UN?cluster=devnet) |
| 6 | Fireball | [`EW28w3NnncHiH9KAhVp9ECcrN5B3Ntr1nbkmXuQtgHQN`](https://explorer.solana.com/address/EW28w3NnncHiH9KAhVp9ECcrN5B3Ntr1nbkmXuQtgHQN?cluster=devnet) |

Re-running `npm run seed` creates a fresh, independent collection with new mints.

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
