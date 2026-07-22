import "dotenv/config";
import path from "node:path";
import { fileURLToPath } from "node:url";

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
};

if (env.sessionSecret === "timy-dev-secret-do-not-use-in-prod") {
  console.warn("[env] SESSION_SECRET not set — using an insecure dev default");
}
