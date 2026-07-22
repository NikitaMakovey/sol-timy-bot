import { readFileSync, existsSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";
import bs58 from "bs58";
import { config as loadEnv } from "dotenv";
import {
  Connection,
  Keypair,
  LAMPORTS_PER_SOL,
  PublicKey,
} from "@solana/web3.js";
import { createUmi } from "@metaplex-foundation/umi-bundle-defaults";
import { irysUploader } from "@metaplex-foundation/umi-uploader-irys";
import {
  keypairIdentity,
  type Umi,
} from "@metaplex-foundation/umi";
import { mplTokenMetadata } from "@metaplex-foundation/mpl-token-metadata";

loadEnv();

export const PROJECT_ROOT = join(
  dirname(fileURLToPath(import.meta.url)),
  ".."
);
export const WALLET_FILE = join(PROJECT_ROOT, ".wallet.json");

export const RPC_URL = process.env.RPC_URL || "https://api.devnet.solana.com";
export const IRYS_ADDRESS =
  process.env.IRYS_ADDRESS || "https://devnet.irys.xyz";

/**
 * Optional recipient wallet. When set, every NFT (collection + balls) is minted
 * directly INTO this wallet (as token owner) so it shows up in that person's
 * Phantom. The seed wallet stays the fee-payer and update authority — no
 * private key from the recipient is ever needed.
 */
export const RECIPIENT_ADDRESS = (process.env.RECIPIENT_ADDRESS || "").trim();

/**
 * Gateway used to *read back* uploaded files. The Umi Irys uploader returns
 * `https://arweave.net/<id>` URLs, but the permanent arweave.net gateway does
 * NOT serve Irys **devnet** uploads — only the devnet gateway does. So for
 * devnet we rewrite URLs to that gateway; for a mainnet Irys node the returned
 * arweave.net URL is already correct and permanent.
 */
export const IRYS_GATEWAY = IRYS_ADDRESS.includes("devnet")
  ? "https://devnet.irys.xyz"
  : "https://arweave.net";

/** Rewrite an uploader-returned URI so it resolves on the correct gateway. */
export function toGatewayUri(uri: string): string {
  const id = uri.split("/").pop();
  if (!id) return uri;
  return `${IRYS_GATEWAY}/${id}`;
}

/**
 * Parse a secret key that is either a base58 string or a JSON number array
 * (the format produced by `solana-keygen`).
 */
function parseSecretKey(raw: string): Uint8Array {
  const trimmed = raw.trim();
  if (trimmed.startsWith("[")) {
    return Uint8Array.from(JSON.parse(trimmed) as number[]);
  }
  return bs58.decode(trimmed);
}

/**
 * Load the payer/authority keypair, in priority order:
 *   1. WALLET_SECRET_KEY env var (base58 or JSON array)
 *   2. .wallet.json in the project root
 * Set `createIfMissing` to generate + persist a throwaway devnet wallet.
 */
export function loadKeypair(createIfMissing = false): Keypair {
  const fromEnv = process.env.WALLET_SECRET_KEY;
  if (fromEnv && fromEnv.length > 0) {
    return Keypair.fromSecretKey(parseSecretKey(fromEnv));
  }

  if (existsSync(WALLET_FILE)) {
    const raw = readFileSync(WALLET_FILE, "utf8");
    return Keypair.fromSecretKey(parseSecretKey(raw));
  }

  if (!createIfMissing) {
    throw new Error(
      "No wallet found. Set WALLET_SECRET_KEY in .env or run `npm run keygen`."
    );
  }

  const keypair = Keypair.generate();
  writeFileSync(WALLET_FILE, JSON.stringify(Array.from(keypair.secretKey)));
  return keypair;
}

/** Build a Umi instance wired to Devnet, Irys uploads, and the given keypair. */
export function makeUmi(keypair: Keypair): Umi {
  const umi = createUmi(RPC_URL)
    .use(mplTokenMetadata())
    .use(irysUploader({ address: IRYS_ADDRESS }));

  const umiKeypair = umi.eddsa.createKeypairFromSecretKey(keypair.secretKey);
  umi.use(keypairIdentity(umiKeypair));
  return umi;
}

/**
 * Ensure the wallet holds at least `minSol`. On Devnet this tries an airdrop;
 * the public faucet is rate-limited, so it logs a hint instead of throwing.
 */
export async function ensureBalance(
  publicKey: PublicKey,
  minSol = 0.5
): Promise<number> {
  const connection = new Connection(RPC_URL, "confirmed");
  let balance = await connection.getBalance(publicKey);
  const balanceSol = balance / LAMPORTS_PER_SOL;

  if (balanceSol >= minSol) {
    return balanceSol;
  }

  console.log(
    `Balance ${balanceSol.toFixed(3)} SOL is below ${minSol} SOL — requesting an airdrop...`
  );
  try {
    const sig = await connection.requestAirdrop(publicKey, 2 * LAMPORTS_PER_SOL);
    await connection.confirmTransaction(sig, "confirmed");
    balance = await connection.getBalance(publicKey);
  } catch (err) {
    console.warn(
      "Airdrop failed (the devnet faucet is often rate-limited). " +
        `Fund the wallet manually at https://faucet.solana.com for address:\n  ${publicKey.toBase58()}`
    );
    console.warn(err instanceof Error ? err.message : err);
  }

  return balance / LAMPORTS_PER_SOL;
}

export function explorerAddress(address: string): string {
  return `https://explorer.solana.com/address/${address}?cluster=devnet`;
}

export const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

/**
 * Public Devnet RPC is load-balanced across nodes with inconsistent state, so a
 * transaction that depends on a freshly created/updated account can transiently
 * fail with propagation errors. Retry with backoff to wait the cluster out.
 */
export async function withRetry<T>(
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
