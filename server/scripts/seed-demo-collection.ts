/**
 * DEV-ONLY demo collection seeder (spec §8.1) — NOT part of the app runtime.
 *
 * The platform never mints. This one-off script exists so the demo has a real
 * pre-existing collection to link: it creates a Metaplex Core collection plus
 * N ticket assets on Devnet, owned by the TREASURY wallet (i.e. already
 * "deposited" for treasury-mode sales), then optionally hands the collection's
 * update authority to your Phantom wallet so the app's "host controls the
 * collection" check passes for you.
 *
 * Usage:
 *   npm run seed:collection -- --host <YOUR_PHANTOM_PUBKEY> [--count 8] [--name "SolTimy Demo Tickets"]
 *
 * Keys are written to server/.keys/ (gitignored). Re-runs reuse them.
 */
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import {
  Connection,
  Keypair,
  LAMPORTS_PER_SOL,
  PublicKey,
  SystemProgram,
  Transaction,
  sendAndConfirmTransaction,
} from "@solana/web3.js";
import { createUmi } from "@metaplex-foundation/umi-bundle-defaults";
import { generateSigner, keypairIdentity, publicKey, sol } from "@metaplex-foundation/umi";
import { fromWeb3JsKeypair } from "@metaplex-foundation/umi-web3js-adapters";
import { create, createCollection, fetchCollection, updateCollectionV1 } from "@metaplex-foundation/mpl-core";
import bs58 from "bs58";

const RPC_URL = process.env.RPC_URL?.trim() || "https://api.devnet.solana.com";
const serverRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const keysDir = path.join(serverRoot, ".keys");

function arg(name: string): string | null {
  const i = process.argv.indexOf(`--${name}`);
  return i >= 0 && process.argv[i + 1] ? process.argv[i + 1] : null;
}

function loadOrCreateKeypair(file: string): Keypair {
  const p = path.join(keysDir, file);
  if (fs.existsSync(p)) {
    return Keypair.fromSecretKey(Uint8Array.from(JSON.parse(fs.readFileSync(p, "utf8"))));
  }
  const kp = Keypair.generate();
  fs.mkdirSync(keysDir, { recursive: true });
  fs.writeFileSync(p, JSON.stringify([...kp.secretKey]));
  return kp;
}

async function main(): Promise<void> {
  const hostArg = arg("host");
  const count = Number(arg("count") ?? 8);
  const name = arg("name") ?? "SolTimy Demo Tickets";
  const host = hostArg ? new PublicKey(hostArg) : null;

  const connection = new Connection(RPC_URL, "confirmed");
  const payer = loadOrCreateKeypair("seed-payer.json");
  const treasuryKp = loadOrCreateKeypair("treasury.json");
  console.log(`rpc:      ${RPC_URL}`);
  console.log(`payer:    ${payer.publicKey.toBase58()}`);
  console.log(`treasury: ${treasuryKp.publicKey.toBase58()}`);
  if (host) console.log(`host:     ${host.toBase58()} (will become collection update authority)`);

  const umi = createUmi(RPC_URL).use(keypairIdentity(fromWeb3JsKeypair(payer)));

  // --- funding ---
  let balance = await connection.getBalance(payer.publicKey);
  console.log(`payer balance: ${balance / LAMPORTS_PER_SOL} SOL`);
  if (balance < 0.3 * LAMPORTS_PER_SOL) {
    console.log("airdropping 1 SOL to payer (devnet faucet)...");
    try {
      await umi.rpc.airdrop(fromWeb3JsKeypair(payer).publicKey, sol(1));
      await new Promise((r) => setTimeout(r, 2000));
      balance = await connection.getBalance(payer.publicKey);
      console.log(`payer balance now: ${balance / LAMPORTS_PER_SOL} SOL`);
    } catch (e) {
      console.error(
        `Airdrop failed (${e instanceof Error ? e.message : e}).\n` +
          `Fund the payer manually at https://faucet.solana.com → ${payer.publicKey.toBase58()} and re-run.`,
      );
      process.exit(1);
    }
  }

  // Treasury pays transfer fees at sale time — top it up from the payer.
  const treasuryBalance = await connection.getBalance(treasuryKp.publicKey);
  if (treasuryBalance < 0.05 * LAMPORTS_PER_SOL) {
    console.log("funding treasury with 0.1 SOL for future transfer fees...");
    await sendAndConfirmTransaction(
      connection,
      new Transaction().add(
        SystemProgram.transfer({
          fromPubkey: payer.publicKey,
          toPubkey: treasuryKp.publicKey,
          lamports: 0.1 * LAMPORTS_PER_SOL,
        }),
      ),
      [payer],
    );
  }

  // --- create the collection (payer holds authority during minting) ---
  const collectionSigner = generateSigner(umi);
  console.log(`creating collection ${collectionSigner.publicKey} ...`);
  await createCollection(umi, {
    collection: collectionSigner,
    name,
    uri: "https://timy.example/collection.json",
  }).sendAndConfirm(umi);
  const collection = await fetchCollection(umi, collectionSigner.publicKey);

  // --- mint N ticket assets straight into treasury custody ---
  const assets: string[] = [];
  for (let i = 1; i <= count; i++) {
    const assetSigner = generateSigner(umi);
    await create(umi, {
      asset: assetSigner,
      collection,
      name: `${name} #${i}`,
      uri: "https://timy.example/ticket.json",
      owner: publicKey(treasuryKp.publicKey.toBase58()),
    }).sendAndConfirm(umi);
    assets.push(String(assetSigner.publicKey));
    console.log(`  minted ${i}/${count}: ${assetSigner.publicKey}`);
  }

  // --- hand collection authority to the host wallet (spec: host OWNS the collection) ---
  if (host) {
    console.log("transferring collection update authority to host...");
    await updateCollectionV1(umi, {
      collection: collectionSigner.publicKey,
      newUpdateAuthority: publicKey(host.toBase58()),
    }).sendAndConfirm(umi);
  }

  const out = {
    network: "devnet",
    rpcUrl: RPC_URL,
    collectionAddress: String(collectionSigner.publicKey),
    collectionName: name,
    hostAuthority: host?.toBase58() ?? payer.publicKey.toBase58(),
    treasury: treasuryKp.publicKey.toBase58(),
    assets,
  };
  fs.writeFileSync(path.join(serverRoot, "seed-output.json"), JSON.stringify(out, null, 2));

  console.log("\n──────────────────────────────────────────────────");
  console.log("Demo collection ready.");
  console.log(`collection: ${out.collectionAddress}`);
  console.log(`explorer:   https://explorer.solana.com/address/${out.collectionAddress}?cluster=devnet`);
  console.log(`assets in treasury custody: ${assets.length}`);
  console.log("\nPaste this address into the Create Event form.");
  console.log("Server env (already the default): TREASURY_KEYPAIR_PATH=.keys/treasury.json");
  console.log(`...or use TREASURY_SECRET=${bs58.encode(treasuryKp.secretKey)}`);
  console.log("──────────────────────────────────────────────────");
}

main().catch((e) => {
  console.error(e);
  process.exit(1);
});
