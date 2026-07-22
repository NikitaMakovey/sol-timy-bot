import crypto from "node:crypto";
import nacl from "tweetnacl";
import bs58 from "bs58";
import { badRequest } from "./errors.js";

/**
 * Sign-In With Solana (spec §6.1): the client signs a server-issued nonce
 * message with `signMessage`; a valid signature proves control of the wallet
 * and mints an app session. Nonces are one-shot and expire after 5 minutes.
 */

const NONCE_TTL_MS = 5 * 60 * 1000;
const nonces = new Map<string, { wallet: string; expiresAt: number }>();

function sweep() {
  const now = Date.now();
  for (const [k, v] of nonces) if (v.expiresAt < now) nonces.delete(k);
}

export function buildSiwsMessage(wallet: string, nonce: string, issuedAt: string): string {
  return [
    "SolTimy wants you to sign in with your Solana account:",
    wallet,
    "",
    "This signature proves you own the wallet. It does not cost gas and does not authorize any transaction.",
    "",
    `Nonce: ${nonce}`,
    `Issued At: ${issuedAt}`,
  ].join("\n");
}

export function issueNonce(wallet: string): { nonce: string; issuedAt: string; message: string } {
  sweep();
  const nonce = crypto.randomBytes(16).toString("hex");
  const issuedAt = new Date().toISOString();
  nonces.set(nonce, { wallet, expiresAt: Date.now() + NONCE_TTL_MS });
  return { nonce, issuedAt, message: buildSiwsMessage(wallet, nonce, issuedAt) };
}

export function verifySiws(params: {
  wallet: string;
  nonce: string;
  issuedAt: string;
  signature: string; // bs58
}): void {
  const entry = nonces.get(params.nonce);
  if (!entry || entry.expiresAt < Date.now() || entry.wallet !== params.wallet) {
    throw badRequest("bad_nonce", "Nonce is unknown, expired, or bound to another wallet");
  }
  const message = new TextEncoder().encode(
    buildSiwsMessage(params.wallet, params.nonce, params.issuedAt),
  );
  let ok = false;
  try {
    ok = nacl.sign.detached.verify(
      message,
      bs58.decode(params.signature),
      bs58.decode(params.wallet),
    );
  } catch {
    ok = false;
  }
  if (!ok) throw badRequest("bad_signature", "Signature verification failed");
  nonces.delete(params.nonce); // one-shot
}
