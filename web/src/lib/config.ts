export const API_BASE = import.meta.env.VITE_API_BASE_URL ?? "http://localhost:8787";
export const RPC_URL = import.meta.env.VITE_RPC_URL ?? "https://api.devnet.solana.com";
/** From phantom.com/portal — enables Google/Apple embedded wallets (spec §12). */
export const PHANTOM_APP_ID = import.meta.env.VITE_PHANTOM_APP_ID ?? "";

/** Uploaded banners/avatars are served by the API server. */
export function assetUrl(pathOrUrl: string | null | undefined): string | null {
  if (!pathOrUrl) return null;
  return pathOrUrl.startsWith("/") ? `${API_BASE}${pathOrUrl}` : pathOrUrl;
}
