import "dotenv/config";
import path from "node:path";
import { fileURLToPath } from "node:url";

/** Deployed `timy_escrow` program (keypair escrow/keys/timy_escrow-keypair.json). */
export const DEFAULT_ESCROW_PROGRAM_ID = "8M89GNxqsGKevFWS1CfwsGgcq3iQnon28yKzajYRz8UV";
/** Metaplex Core program — same id on every cluster. */
export const MPL_CORE_PROGRAM_ID = "CoREENxT6tW1HoK8ypY1SxRMZTcVPm7R94rH4PZNhX7d";

const serverRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

function str(name: string, fallback?: string): string {
  const v = process.env[name];
  if (v && v.trim() !== "") return v.trim();
  if (fallback !== undefined) return fallback;
  throw new Error(`Missing required env var ${name}`);
}

export const env = {
  serverRoot,
  port: Number(str("PORT", "8787")),
  webOrigin: str("WEB_ORIGIN", "http://localhost:5173"),
  sessionSecret: str("SESSION_SECRET", "timy-dev-secret-do-not-use-in-prod"),
  rpcUrl: str("RPC_URL", "https://api.devnet.solana.com"),
  dasRpcUrl: process.env.DAS_RPC_URL?.trim() || null,
  treasurySecret: process.env.TREASURY_SECRET?.trim() || null,
  treasuryKeypairPath: process.env.TREASURY_KEYPAIR_PATH?.trim() || null,
  uploadDir: path.resolve(serverRoot, str("UPLOAD_DIR", "uploads")),

  // --- chain indexer (docs/ARCHITECTURE-rust.md §2–3); all optional ---
  /** Base URL of timy-indexer. Unset → ownership reads go straight to RPC/DAS. */
  indexerUrl: process.env.INDEXER_URL?.trim().replace(/\/+$/, "") || null,
  /** Bearer token for indexer write endpoints (`POST /v1/watch`). */
  indexerApiToken: process.env.INDEXER_API_TOKEN?.trim() || null,
  /** Shared HMAC secret for `POST /internal/chain-events`. Unset → webhook disabled (503). */
  indexerWebhookSecret: process.env.INDEXER_WEBHOOK_SECRET?.trim() || null,
  /** Per-request timeout for indexer calls before falling back to RPC/DAS. */
  indexerTimeoutMs: Number(str("INDEXER_TIMEOUT_MS", "2500")),
  /** `timy_escrow` program id (escrow sale mode). */
  escrowProgramId: str("ESCROW_PROGRAM_ID", DEFAULT_ESCROW_PROGRAM_ID),
};

if (env.sessionSecret === "timy-dev-secret-do-not-use-in-prod") {
  console.warn("[env] SESSION_SECRET not set — using an insecure dev default");
}
