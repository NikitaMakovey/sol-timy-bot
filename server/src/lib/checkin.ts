import nacl from "tweetnacl";
import bs58 from "bs58";

/**
 * Door check-in QR verification (spec §7).
 *
 * The naive design ("sign every rotation with the wallet") would pop a wallet
 * approval every 30–60s at the door. Instead the app uses a delegated
 * ephemeral key, still rooted in a wallet signature:
 *
 *  1. When the attendee opens their ticket QR, the app generates an ephemeral
 *     ed25519 keypair and the WALLET signs one delegation certificate:
 *     "this ephemeral key may present my ticket for event E until <expiry>".
 *  2. The QR then rotates every ~40s, each payload signed by the EPHEMERAL key
 *     (no wallet popups). A screenshot goes stale after the TTL.
 *  3. The scanner submits the QR; we verify the wallet→ephemeral delegation,
 *     the ephemeral signature, and freshness — then check on-chain ownership
 *     and the one-time-use flag in the DB (done by the route).
 *
 * QR content = base64url(JSON):
 *   { p: { e: eventId, w: wallet, m: nftMint, t: unixSeconds, n: nonce },
 *     s: bs58 ephemeral signature over payloadMessage(p),
 *     c: { d: ephemeralPubkey(bs58), x: unixSeconds expiry, s: bs58 wallet signature over certMessage } }
 */

export const QR_TTL_SECONDS = 75; // payload freshness window (rotation is ~40s)

export interface QrPayload {
  eventId: string;
  wallet: string;
  nftMint: string;
  issuedAt: number;
}

export type QrParseResult =
  | { status: "ok"; payload: QrPayload }
  | { status: "expired" }
  | { status: "invalid"; reason: string };

export function certMessage(wallet: string, delegate: string, eventId: string, expiresAt: number): string {
  return `SolTimy check-in key\nwallet: ${wallet}\nkey: ${delegate}\nevent: ${eventId}\nexpires: ${expiresAt}`;
}

export function payloadMessage(p: { e: string; w: string; m: string; t: number; n: string }): string {
  return `timy-checkin v1|${p.e}|${p.w}|${p.m}|${p.t}|${p.n}`;
}

function verifySig(message: string, signature: string, signer: string): boolean {
  try {
    return nacl.sign.detached.verify(
      new TextEncoder().encode(message),
      bs58.decode(signature),
      bs58.decode(signer),
    );
  } catch {
    return false;
  }
}

export function verifyQr(qr: string, expectedEventId: string): QrParseResult {
  let data: {
    p?: { e?: string; w?: string; m?: string; t?: number; n?: string };
    s?: string;
    c?: { d?: string; x?: number; s?: string };
  };
  try {
    data = JSON.parse(Buffer.from(qr, "base64url").toString("utf8"));
  } catch {
    return { status: "invalid", reason: "Not a SolTimy ticket QR" };
  }
  const p = data.p;
  const c = data.c;
  if (!p?.e || !p.w || !p.m || !p.t || !p.n || !data.s || !c?.d || !c.x || !c.s) {
    return { status: "invalid", reason: "Malformed QR payload" };
  }
  if (p.e !== expectedEventId) {
    return { status: "invalid", reason: "QR is for a different event" };
  }

  const now = Math.floor(Date.now() / 1000);
  // Delegation: wallet authorized the ephemeral key for this event.
  if (c.x < now) return { status: "expired" };
  if (!verifySig(certMessage(p.w, c.d, p.e, c.x), c.s, p.w)) {
    return { status: "invalid", reason: "Wallet delegation signature invalid" };
  }
  // Rotating payload: signed by the delegated key, fresh within TTL.
  if (!verifySig(payloadMessage(p as Required<typeof p>), data.s, c.d)) {
    return { status: "invalid", reason: "Payload signature invalid" };
  }
  if (Math.abs(now - p.t) > QR_TTL_SECONDS) return { status: "expired" };

  return {
    status: "ok",
    payload: { eventId: p.e, wallet: p.w, nftMint: p.m, issuedAt: p.t },
  };
}
