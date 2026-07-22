import { readFileSync, existsSync } from "node:fs";
import { join } from "node:path";
import { publicKey } from "@metaplex-foundation/umi";
import { fetchDigitalAssetWithAssociatedToken } from "@metaplex-foundation/mpl-token-metadata";
import { PROJECT_ROOT, loadKeypair, makeUmi } from "./lib.js";

const OUTPUT_FILE = join(PROJECT_ROOT, "collection-output.json");

interface Output {
  owner?: string;
  authority: string;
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
  const expectedOwner = output.owner ?? output.authority;
  console.log(`Collection: ${output.collection.name} (${expected})`);
  console.log(`Expected owner / authority: ${expectedOwner}\n`);

  let verifiedCount = 0;
  let ownedCount = 0;
  let authorityCount = 0;
  const total = output.nfts.length;
  for (const nft of output.nfts) {
    const asset = await fetchDigitalAssetWithAssociatedToken(
      umi,
      publicKey(nft.mint),
      publicKey(expectedOwner)
    );
    const collection = asset.metadata.collection;
    const isVerified =
      collection.__option === "Some" &&
      collection.value.verified &&
      collection.value.key === expected;
    const isOwned = asset.token.amount === 1n;
    const isAuthority = asset.metadata.updateAuthority === expectedOwner;
    if (isVerified) verifiedCount++;
    if (isOwned) ownedCount++;
    if (isAuthority) authorityCount++;
    console.log(
      `${isVerified ? "✅" : "❌"} verified  ${
        isOwned ? "✅" : "❌"
      } owned  ${isAuthority ? "✅" : "❌"} authority  ${asset.metadata.name.padEnd(
        24
      )} ${nft.mint}`
    );
  }

  console.log(
    `\n${verifiedCount}/${total} verified members · ` +
      `${ownedCount}/${total} held · ` +
      `${authorityCount}/${total} controlled by ${expectedOwner}.`
  );
  if (verifiedCount !== total || ownedCount !== total) process.exit(1);
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
