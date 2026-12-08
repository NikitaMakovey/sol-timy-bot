/**
 * DEV-ONLY demo collection seeder (spec §8.1) — NOT part of the app runtime.
 *
 * The platform never mints. This one-off script gives a host a real,
 * pre-existing collection to link: it creates a Metaplex Core collection plus
 * N ticket assets on Devnet, mints every asset straight into the HOST wallet
 * and hands the collection's update authority to the host. The host then
 * creates the event in the web app, signs `timy_escrow::create_sale` and
 * deposits the assets into the Sale PDA from the event's Escrow panel.
 *
 * Usage:
 *   npm run seed:collection -w server -- --host <HOST_PUBKEY> [--count 8] [--name "SolTimy Demo Tickets"]
 *                                        [--payer <keypair.json>]
 *
 * The payer (fees + rent, ~0.02 SOL per asset) is a Solana CLI keypair file:
 * --payer, else $SEED_PAYER_KEYPAIR, else ~/.config/solana/id.json. It only
 * pays and temporarily holds the collection authority; it never owns assets.
 * If it is low on SOL the script asks the devnet faucet for 1 SOL.
 */
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { createUmi } from "@metaplex-foundation/umi-bundle-defaults";
import { generateSigner, keypairIdentity, publicKey, sol } from "@metaplex-foundation/umi";
import { create, createCollection, fetchCollection, updateCollectionV1 } from "@metaplex-foundation/mpl-core";

const RPC_URL = process.env.RPC_URL?.trim() || "https://api.devnet.solana.com";

function arg(name: string): string | null {
  const i = process.argv.indexOf(`--${name}`);
  return i >= 0 && process.argv[i + 1] ? process.argv[i + 1] : null;
}

function fail(msg: string): never {
  console.error(`❌ ${msg}`);
  process.exit(1);
}

async function main(): Promise<void> {
  const hostArg = arg("host");
  if (!hostArg) fail("--host <HOST_PUBKEY> is required (the wallet that will host the event)");
  const count = Number(arg("count") ?? 8);
  if (!Number.isInteger(count) || count < 1 || count > 100) fail("--count must be an integer between 1 and 100");
  const name = arg("name") ?? "SolTimy Demo Tickets";
  let host;
  try {
    host = publicKey(hostArg);
  } catch {
    fail(`--host is not a valid Solana address: ${hostArg}`);
  }

  const payerPath =
    arg("payer") ?? process.env.SEED_PAYER_KEYPAIR?.trim() ?? path.join(os.homedir(), ".config/solana/id.json");
  if (!fs.existsSync(payerPath)) {
    fail(
      `payer keypair not found at ${payerPath}.\n` +
        "   Create one with `solana-keygen new -o <file>` and pass --payer <file> (or set SEED_PAYER_KEYPAIR).",
    );
  }

  const umi = createUmi(RPC_URL);
  const payer = umi.eddsa.createKeypairFromSecretKey(
    Uint8Array.from(JSON.parse(fs.readFileSync(payerPath, "utf8")) as number[]),
  );
  umi.use(keypairIdentity(payer));
  console.log(`rpc:   ${RPC_URL}`);
  console.log(`payer: ${payer.publicKey} (${payerPath})`);
  console.log(`host:  ${host} (receives the assets + collection update authority)`);

  // --- funding ---
  let balance = await umi.rpc.getBalance(payer.publicKey);
  console.log(`payer balance: ${Number(balance.basisPoints) / 1e9} SOL`);
  if (balance.basisPoints < sol(0.05 + 0.02 * count).basisPoints) {
    console.log("airdropping 1 SOL to payer (devnet faucet)...");
    try {
      await umi.rpc.airdrop(payer.publicKey, sol(1));
      balance = await umi.rpc.getBalance(payer.publicKey);
      console.log(`payer balance now: ${Number(balance.basisPoints) / 1e9} SOL`);
    } catch (e) {
      fail(
        `airdrop failed (${e instanceof Error ? e.message : e}).\n` +
          `   Fund the payer at https://faucet.solana.com → ${payer.publicKey} and re-run.`,
      );
    }
  }

  // --- create the collection (payer holds the update authority while minting) ---
  const collectionSigner = generateSigner(umi);
  console.log(`creating collection ${collectionSigner.publicKey} ...`);
  await createCollection(umi, {
    collection: collectionSigner,
    name,
    uri: "https://timy.example/collection.json",
  }).sendAndConfirm(umi);
  const collection = await fetchCollection(umi, collectionSigner.publicKey);

  // --- mint N ticket assets straight into the host wallet ---
  const assets: string[] = [];
  for (let i = 1; i <= count; i++) {
    const assetSigner = generateSigner(umi);
    await create(umi, {
      asset: assetSigner,
      collection,
      name: `${name} #${i}`,
      uri: "https://timy.example/ticket.json",
      owner: host,
    }).sendAndConfirm(umi);
    assets.push(String(assetSigner.publicKey));
    console.log(`  minted ${i}/${count}: ${assetSigner.publicKey}`);
  }

  // --- the host must be the update authority for timy_escrow::create_sale ---
  console.log("transferring collection update authority to host...");
  await updateCollectionV1(umi, {
    collection: collectionSigner.publicKey,
    newUpdateAuthority: host,
  }).sendAndConfirm(umi);

  console.log("\n──────────────────────────────────────────────────");
  console.log("Demo collection ready.");
  console.log(`collection: ${collectionSigner.publicKey}`);
  console.log(`explorer:   https://explorer.solana.com/address/${collectionSigner.publicKey}?cluster=devnet`);
  console.log(`assets in host wallet ${host}: ${assets.length}`);
  console.log("\nNext: sign in to the web app with the host wallet, create an event with");
  console.log("this collection address, sign create_sale, then deposit the assets.");
  console.log("──────────────────────────────────────────────────");
}

main().catch((e) => {
  console.error(e);
  process.exit(1);
});
