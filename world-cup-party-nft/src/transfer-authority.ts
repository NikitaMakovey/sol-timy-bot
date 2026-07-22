import { readFileSync, existsSync } from "node:fs";
import { join } from "node:path";
import { publicKey, some } from "@metaplex-foundation/umi";
import { updateV1 } from "@metaplex-foundation/mpl-token-metadata";
import {
  PROJECT_ROOT,
  RECIPIENT_ADDRESS,
  explorerAddress,
  loadKeypair,
  makeUmi,
  withRetry,
} from "./lib.js";

const OUTPUT_FILE = join(PROJECT_ROOT, "collection-output.json");

interface Output {
  owner?: string;
  authority: string;
  collection: { name: string; mint: string };
  nfts: { name: string; mint: string }[];
}

/**
 * Transfer the on-chain UPDATE AUTHORITY of the collection NFT and every ball
 * to a new wallet, making that wallet the true owner/controller of the
 * collection. The current update authority (the seed wallet) signs the handoff,
 * so the new owner's private key is NOT required.
 *
 * Target wallet: NEW_AUTHORITY env var, else RECIPIENT_ADDRESS, else the owner
 * recorded in collection-output.json.
 */
async function main() {
  if (!existsSync(OUTPUT_FILE)) {
    throw new Error(
      "collection-output.json not found — run `npm run seed` first."
    );
  }
  const output = JSON.parse(readFileSync(OUTPUT_FILE, "utf8")) as Output;

  const target =
    process.env.NEW_AUTHORITY?.trim() || RECIPIENT_ADDRESS || output.owner;
  if (!target) {
    throw new Error(
      "No target authority. Set NEW_AUTHORITY or RECIPIENT_ADDRESS."
    );
  }
  const newAuthority = publicKey(target);

  const umi = makeUmi(loadKeypair());
  console.log("Current authority (signer):", umi.identity.publicKey);
  console.log("New update authority:      ", newAuthority);
  if (umi.identity.publicKey === newAuthority) {
    console.log("\nAlready the update authority — nothing to do.");
    return;
  }

  // Order matters: transfer the member NFTs first, then the collection last, so
  // the seed wallet keeps authority long enough to touch every item.
  const targets = [
    ...output.nfts.map((n) => ({ label: n.name, mint: n.mint })),
    { label: `collection ${output.collection.name}`, mint: output.collection.mint },
  ];

  for (const { label, mint } of targets) {
    console.log(`Transferring authority: ${label} (${mint})`);
    await withRetry(`update ${mint}`, () =>
      updateV1(umi, {
        mint: publicKey(mint),
        newUpdateAuthority: some(newAuthority),
      }).sendAndConfirm(umi)
    );
  }

  console.log("\n=== Done ===");
  console.log(`Update authority of the collection + ${output.nfts.length} NFTs`);
  console.log(`is now: ${newAuthority}`);
  console.log(explorerAddress(newAuthority.toString()));
  console.log(
    "\nNote: this seed wallet can no longer update these NFTs. The new owner" +
      " (who also holds the tokens) now fully controls the collection."
  );
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
