import fs from "node:fs";
import path from "node:path";
import { Connection, Keypair } from "@solana/web3.js";
import { createUmi } from "@metaplex-foundation/umi-bundle-defaults";
import { keypairIdentity } from "@metaplex-foundation/umi";
import { fromWeb3JsKeypair } from "@metaplex-foundation/umi-web3js-adapters";
import bs58 from "bs58";
import { env } from "../env.js";

export const connection = new Connection(env.rpcUrl, "confirmed");

export function parseSecretKey(raw: string): Keypair {
  const trimmed = raw.trim();
  if (trimmed.startsWith("[")) {
    return Keypair.fromSecretKey(Uint8Array.from(JSON.parse(trimmed)));
  }
  return Keypair.fromSecretKey(bs58.decode(trimmed));
}

function loadTreasury(): Keypair | null {
  if (env.treasurySecret) return parseSecretKey(env.treasurySecret);
  if (env.treasuryKeypairPath) {
    const p = path.isAbsolute(env.treasuryKeypairPath)
      ? env.treasuryKeypairPath
      : path.resolve(env.serverRoot, env.treasuryKeypairPath);
    if (fs.existsSync(p)) {
      return parseSecretKey(fs.readFileSync(p, "utf8"));
    }
  }
  return null;
}

// The treasury is a transfer/seller key only (spec §8) — never a mint authority.
// Null means `treasury` sale mode is unavailable until a key is configured.
export const treasury = loadTreasury();

export const umi = (() => {
  const u = createUmi(env.rpcUrl);
  if (treasury) u.use(keypairIdentity(fromWeb3JsKeypair(treasury)));
  return u;
})();

if (treasury) {
  console.log(`[solana] treasury wallet: ${treasury.publicKey.toBase58()}`);
} else {
  console.warn(
    "[solana] no treasury key configured — treasury-mode sales disabled (set TREASURY_SECRET or TREASURY_KEYPAIR_PATH)",
  );
}
console.log(`[solana] rpc: ${env.rpcUrl}${env.dasRpcUrl ? " (+DAS)" : " (no DAS — Core collections only)"}`);
