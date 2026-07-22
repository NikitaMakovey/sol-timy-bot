import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import {
  createGenericFile,
  generateSigner,
  percentAmount,
  publicKey,
  some,
  type Umi,
} from "@metaplex-foundation/umi";
import {
  createNft,
  findMetadataPda,
  verifyCollectionV1,
} from "@metaplex-foundation/mpl-token-metadata";
import { base58 } from "@metaplex-foundation/umi/serializers";
import {
  BALLS,
  COLLECTION,
  SELLER_FEE_BASIS_POINTS,
  SYMBOL,
  type BallDefinition,
} from "./config.js";
import {
  PROJECT_ROOT,
  RPC_URL,
  ensureBalance,
  explorerAddress,
  loadKeypair,
  makeUmi,
  toGatewayUri,
  RECIPIENT_ADDRESS,
} from "./lib.js";

const IMAGES_DIR = join(PROJECT_ROOT, "assets", "images");
const OUTPUT_FILE = join(PROJECT_ROOT, "collection-output.json");
const SELLER_FEE = percentAmount(SELLER_FEE_BASIS_POINTS / 100, 2);

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

/**
 * Public Devnet RPC is load-balanced across nodes with inconsistent state, so
 * a transaction that depends on a freshly created account can transiently fail
 * with propagation errors. Retry with backoff to wait the cluster out.
 */
async function withRetry<T>(
  label: string,
  fn: () => Promise<T>,
  attempts = 6
): Promise<T> {
  let lastErr: unknown;
  for (let attempt = 1; attempt <= attempts; attempt++) {
    try {
      return await fn();
    } catch (err) {
      lastErr = err;
      const msg = err instanceof Error ? err.message : String(err);
      console.warn(`  ${label}: attempt ${attempt}/${attempts} failed (${msg})`);
      if (attempt < attempts) await sleep(3000 * attempt);
    }
  }
  throw lastErr;
}

/** Upload a local PNG once, caching by filename so shared art isn't re-uploaded. */
function makeImageUploader(umi: Umi) {
  const cache = new Map<string, Promise<string>>();
  return (fileName: string): Promise<string> => {
    let pending = cache.get(fileName);
    if (!pending) {
      pending = (async () => {
        const bytes = readFileSync(join(IMAGES_DIR, fileName));
        const file = createGenericFile(new Uint8Array(bytes), fileName, {
          contentType: "image/png",
        });
        const [uri] = await umi.uploader.upload([file]);
        const gatewayUri = toGatewayUri(uri);
        console.log(`  uploaded image ${fileName} -> ${gatewayUri}`);
        return gatewayUri;
      })();
      cache.set(fileName, pending);
    }
    return pending;
  };
}

async function uploadCollectionMetadata(
  umi: Umi,
  imageUri: string
): Promise<string> {
  const uri = await umi.uploader.uploadJson({
    name: COLLECTION.name,
    symbol: SYMBOL,
    description: COLLECTION.description,
    image: imageUri,
    external_url: COLLECTION.external_url,
    properties: {
      files: [{ uri: imageUri, type: "image/png" }],
      category: "image",
    },
  });
  return toGatewayUri(uri);
}

async function uploadBallMetadata(
  umi: Umi,
  ball: BallDefinition,
  imageUri: string
): Promise<string> {
  const uri = await umi.uploader.uploadJson({
    name: ball.name,
    symbol: SYMBOL,
    description: ball.description,
    image: imageUri,
    external_url: COLLECTION.external_url,
    attributes: ball.attributes,
    properties: {
      files: [{ uri: imageUri, type: "image/png" }],
      category: "image",
    },
  });
  return toGatewayUri(uri);
}

async function main() {
  console.log("=== World Cup Party — Devnet collection seeder ===");
  console.log("RPC:", RPC_URL);

  const keypair = loadKeypair(true);
  const umi = makeUmi(keypair);
  console.log("Authority wallet:", keypair.publicKey.toBase58());

  // If a recipient is configured, mint every NFT directly into that wallet.
  const tokenOwner = RECIPIENT_ADDRESS
    ? publicKey(RECIPIENT_ADDRESS)
    : undefined;
  console.log(
    "NFT owner:",
    tokenOwner ? `${tokenOwner} (recipient)` : "authority wallet (self)"
  );

  const balance = await ensureBalance(keypair.publicKey, 0.5);
  console.log(`Balance: ${balance.toFixed(3)} SOL\n`);
  if (balance <= 0) {
    throw new Error(
      "Wallet has 0 SOL. Fund it (https://faucet.solana.com) and re-run."
    );
  }

  const uploadImage = makeImageUploader(umi);

  // 1) Collection NFT --------------------------------------------------------
  console.log("Uploading collection art + metadata...");
  const collectionImageUri = await uploadImage(COLLECTION.image);
  const collectionMetadataUri = await uploadCollectionMetadata(
    umi,
    collectionImageUri
  );

  console.log("Creating collection NFT...");
  const collectionMint = generateSigner(umi);
  // Finalize the collection before minting members so every RPC node sees it.
  await withRetry("create collection", () =>
    createNft(umi, {
      mint: collectionMint,
      name: COLLECTION.name,
      symbol: SYMBOL,
      uri: collectionMetadataUri,
      sellerFeeBasisPoints: SELLER_FEE,
      isCollection: true,
      ...(tokenOwner ? { tokenOwner } : {}),
    }).sendAndConfirm(umi, { confirm: { commitment: "finalized" } })
  );
  console.log(
    `  collection mint: ${collectionMint.publicKey}\n  ${explorerAddress(
      collectionMint.publicKey
    )}\n`
  );

  // 2) Member NFTs (one per soccer ball) ------------------------------------
  const minted: {
    name: string;
    mint: string;
    metadataUri: string;
    imageUri: string;
    explorer: string;
  }[] = [];

  for (const [index, ball] of BALLS.entries()) {
    console.log(`Minting ${index + 1}/${BALLS.length}: ${ball.name}`);
    const imageUri = await uploadImage(ball.image);
    const metadataUri = await uploadBallMetadata(umi, ball, imageUri);

    const ballMint = generateSigner(umi);
    await withRetry(`mint ${ball.onChainName}`, () =>
      createNft(umi, {
        mint: ballMint,
        name: ball.onChainName,
        symbol: SYMBOL,
        uri: metadataUri,
        sellerFeeBasisPoints: SELLER_FEE,
        collection: some({ key: collectionMint.publicKey, verified: false }),
        ...(tokenOwner ? { tokenOwner } : {}),
      }).sendAndConfirm(umi)
    );

    // Verify the NFT as a genuine member of the collection.
    await withRetry(`verify ${ball.onChainName}`, () =>
      verifyCollectionV1(umi, {
        metadata: findMetadataPda(umi, { mint: ballMint.publicKey }),
        collectionMint: collectionMint.publicKey,
        authority: umi.identity,
      }).sendAndConfirm(umi)
    );

    console.log(`  mint: ${ballMint.publicKey} (verified)`);
    minted.push({
      name: ball.name,
      mint: ballMint.publicKey,
      metadataUri,
      imageUri,
      explorer: explorerAddress(ballMint.publicKey),
    });
  }

  // 3) Persist + summarize ---------------------------------------------------
  const output = {
    network: "devnet",
    createdAt: new Date().toISOString(),
    authority: keypair.publicKey.toBase58(),
    owner: tokenOwner ? tokenOwner.toString() : keypair.publicKey.toBase58(),
    collection: {
      name: COLLECTION.name,
      symbol: SYMBOL,
      mint: collectionMint.publicKey,
      metadataUri: collectionMetadataUri,
      imageUri: collectionImageUri,
      explorer: explorerAddress(collectionMint.publicKey),
    },
    nfts: minted,
  };
  writeFileSync(OUTPUT_FILE, JSON.stringify(output, null, 2));

  console.log("\n=== Done ===");
  console.log(`Collection address: ${collectionMint.publicKey}`);
  console.log(`Minted ${minted.length} soccer-ball NFTs.`);
  console.log(`Owned by: ${output.owner}`);
  console.log(`Details written to ${OUTPUT_FILE}`);
  console.log(
    "\nUse this collection address as a demo 'World Cup Party' event collection."
  );
}

main().catch((err) => {
  // Surface signature-bearing errors nicely.
  if (err && typeof err === "object" && "signature" in err) {
    try {
      const sig = base58.deserialize((err as { signature: Uint8Array }).signature)[0];
      console.error("Failed transaction signature:", sig);
    } catch {
      /* ignore */
    }
  }
  console.error(err);
  process.exit(1);
});
