import { readFileSync, existsSync } from "node:fs";
import { join } from "node:path";
import { publicKey } from "@metaplex-foundation/umi";
import { fetchDigitalAsset } from "@metaplex-foundation/mpl-token-metadata";
import { PROJECT_ROOT, loadKeypair, makeUmi } from "./lib.js";

const OUTPUT_FILE = join(PROJECT_ROOT, "collection-output.json");

interface Output {
  collection: { name: string; mint: string };
  nfts: { name: string; mint: string }[];
}

/** Read collection-output.json and confirm each NFT's on-chain collection membership. */
async function main() {
  if (!existsSync(OUTPUT_FILE)) {
    throw new Error(
      "collection-output.json not found — run `npm run seed` first."
    );
  }
  const output = JSON.parse(readFileSync(OUTPUT_FILE, "utf8")) as Output;

  const umi = makeUmi(loadKeypair());
  const expected = output.collection.mint;
  console.log(`Collection: ${output.collection.name} (${expected})\n`);

  let verifiedCount = 0;
  for (const nft of output.nfts) {
    const asset = await fetchDigitalAsset(umi, publicKey(nft.mint));
    const collection = asset.metadata.collection;
    const isVerified =
      collection.__option === "Some" &&
      collection.value.verified &&
      collection.value.key === expected;
    if (isVerified) verifiedCount++;
    console.log(
      `${isVerified ? "✅" : "❌"} ${asset.metadata.name.padEnd(24)} ${nft.mint}`
    );
  }

  console.log(
    `\n${verifiedCount}/${output.nfts.length} NFTs are verified members of the collection.`
  );
  if (verifiedCount !== output.nfts.length) process.exit(1);
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
