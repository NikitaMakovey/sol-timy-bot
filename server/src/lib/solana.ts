import { Connection } from "@solana/web3.js";
import { createUmi } from "@metaplex-foundation/umi-bundle-defaults";
import { env } from "../env.js";

/**
 * Read-only chain access. The server holds no key and never signs: hosts sign
 * `create_sale` / `deposit` / `withdraw`, buyers sign `buy` (timy_escrow).
 */
export const connection = new Connection(env.rpcUrl, "confirmed");

/** Umi without an identity — used only for Metaplex Core account reads. */
export const umi = createUmi(env.rpcUrl);

console.log(`[solana] rpc: ${env.rpcUrl}${env.dasRpcUrl ? " (+DAS)" : " (no DAS — mpl-core account scans)"}`);
