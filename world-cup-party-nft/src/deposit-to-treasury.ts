import { readFileSync, existsSync } from "node:fs";
import { isAbsolute, join, resolve } from "node:path";
import { Connection, Keypair, LAMPORTS_PER_SOL, PublicKey } from "@solana/web3.js";
import { publicKey } from "@metaplex-foundation/umi";
import {
  fetchDigitalAsset,
  transferV1,
  TokenStandard,
} from "@metaplex-foundation/mpl-token-metadata";
import bs58 from "bs58";
import {
  PROJECT_ROOT,
  RPC_URL,
  explorerAddress,
  loadKeypair,
  makeUmi,
} from "./lib.js";

/**
 * Deposit an existing collection's ticket NFTs into the SolTimy treasury so the
 * app can sell them (spec §6.2 step 4 — "deposit them there to stock inventory").
 *
 * The platform NEVER mints: this script only *transfers* NFTs the source wallet
 * already owns. It:
 *   1. loads the source (collection owner) wallet via loadKeypair()
 *      (WALLET_SECRET_KEY env or world-cup-party-nft/.wallet.json),
 *   2. scans that wallet's SPL token accounts on a plain RPC (no DAS key needed),
 *   3. keeps the NFTs that are *verified* members of the target collection,
 *   4. transfers each one to the treasury wallet.
 *
 * Usage:
 *   npm run deposit                         # defaults: WCP collection -> server treasury
 *   npm run deposit -- --collection <mint>  # a different collection
 *   npm run deposit -- --to <pubkey>        # a different destination wallet
 *   npm run deposit -- --dry-run            # list what WOULD transfer, do nothing
 */

const DEFAULT_COLLECTION = "Bssa1xUhogZkfG6JAPmsrL6QBGD9mrJMnrodgbdD3PS"; // "World Cup Party" (devnet, Token-Metadata)
const TOKEN_PROGRAM_ID = new PublicKey("TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA");

interface Args {
  collection: string;
  to: string | null;
  dryRun: boolean;
}

function parseArgs(argv: string[]): Args {
  const out: Args = { collection: DEFAULT_COLLECTION, to: null, dryRun: false };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a === "--collection" || a === "-c") out.collection = String(argv[++i] ?? "");
    else if (a === "--to" || a === "-t") out.to = String(argv[++i] ?? "");
    else if (a === "--dry-run") out.dryRun = true;
  }
  if (process.env.COLLECTION_ADDRESS) out.collection = process.env.COLLECTION_ADDRESS;
  if (!out.to && process.env.TREASURY_ADDRESS) out.to = process.env.TREASURY_ADDRESS;
  return out;
}

/** Resolve the treasury destination: explicit flag/env, else read the server keypair file. */
function resolveTreasury(explicit: string | null): PublicKey {
  if (explicit) return new PublicKey(explicit);

  const path = process.env.TREASURY_KEYPAIR_PATH
    ? isAbsolute(process.env.TREASURY_KEYPAIR_PATH)
      ? process.env.TREASURY_KEYPAIR_PATH
      : resolve(PROJECT_ROOT, process.env.TREASURY_KEYPAIR_PATH)
    : join(PROJECT_ROOT, "..", "server", ".keys", "treasury.json");

  if (!existsSync(path)) {
    throw new Error(
      `No treasury destination. Pass --to <pubkey>, set TREASURY_ADDRESS, or make ${path} readable.`,
    );
  }
  const raw = readFileSync(path, "utf8").trim();
  const secret = raw.startsWith("[") ? Uint8Array.from(JSON.parse(raw)) : bs58.decode(raw);
  return Keypair.fromSecretKey(secret).publicKey;
}

/** Mints of NFTs (amount 1, 0 decimals) currently held by `owner`, via a plain RPC. */
async function heldNftMints(connection: Connection, owner: PublicKey): Promise<string[]> {
  const { value } = await connection.getParsedTokenAccountsByOwner(owner, {
    programId: TOKEN_PROGRAM_ID,
  });
  const mints: string[] = [];
  for (const { account } of value) {
    const info = account.data.parsed?.info;
    const amt = info?.tokenAmount;
    if (info?.mint && amt?.decimals === 0 && amt?.uiAmount === 1) {
      mints.push(String(info.mint));
    }
  }
  return mints;
}

async function main() {
  const args = parseArgs(process.argv.slice(2));
  const collection = new PublicKey(args.collection).toBase58();

  const source = loadKeypair();
  const umi = makeUmi(source);
  const connection = new Connection(RPC_URL, "confirmed");
  const treasury = resolveTreasury(args.to);

  if (treasury.toBase58() === source.publicKey.toBase58()) {
    throw new Error("Source and treasury are the same wallet — nothing to deposit.");
  }

  console.log(`Source (collection owner): ${source.publicKey.toBase58()}`);
  console.log(`Treasury (destination):    ${treasury.toBase58()}`);
  console.log(`Collection:                ${collection}`);
  console.log(`RPC:                       ${RPC_URL}\n`);

  const balanceSol = (await connection.getBalance(source.publicKey)) / LAMPORTS_PER_SOL;
  if (balanceSol < 0.01) {
    console.warn(
      `⚠️  Source balance is ${balanceSol.toFixed(4)} SOL. Transfers (and creating the ` +
        `treasury's token accounts) need a little SOL for fees/rent. ` +
        `Fund ${source.publicKey.toBase58()} at https://faucet.solana.com if a transfer fails.\n`,
    );
  }

  console.log("Scanning source wallet for collection members…");
  const mints = await heldNftMints(connection, source.publicKey);

  const members: { mint: string; name: string }[] = [];
  for (const mint of mints) {
    try {
      const asset = await fetchDigitalAsset(umi, publicKey(mint));
      const col = asset.metadata.collection;
      const belongs =
        col.__option === "Some" && col.value.verified && col.value.key === collection;
      if (belongs) members.push({ mint, name: asset.metadata.name });
    } catch {
      /* not a Token-Metadata asset (or fetch hiccup) — skip */
    }
  }

  if (members.length === 0) {
    console.log(
      "\nNo verified members of this collection are held by the source wallet — nothing to deposit.",
    );
    return;
  }

  console.log(`\nFound ${members.length} NFT(s) to deposit:`);
  for (const m of members) console.log(`  • ${m.name.padEnd(24)} ${m.mint}`);

  if (args.dryRun) {
    console.log("\n--dry-run: no transfers sent.");
    return;
  }

  console.log("");
  let ok = 0;
  for (const m of members) {
    try {
      const { signature } = await transferV1(umi, {
        mint: publicKey(m.mint),
        authority: umi.identity,
        tokenOwner: publicKey(source.publicKey.toBase58()),
        destinationOwner: publicKey(treasury.toBase58()),
        tokenStandard: TokenStandard.NonFungible,
      }).sendAndConfirm(umi, { confirm: { commitment: "confirmed" } });
      ok++;
      console.log(`✅ ${m.name.padEnd(24)} → treasury  (tx ${bs58.encode(signature)})`);
    } catch (err) {
      console.error(`❌ ${m.name.padEnd(24)} failed: ${err instanceof Error ? err.message : err}`);
    }
  }

  console.log(`\nDeposited ${ok}/${members.length} NFT(s) into the treasury.`);
  console.log(`Treasury on Explorer: ${explorerAddress(treasury.toBase58())}`);
  if (ok < members.length) process.exit(1);
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
