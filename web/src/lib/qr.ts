import nacl from "tweetnacl";
import bs58 from "bs58";

/**
 * Client half of the anti-screenshot check-in QR (see server lib/checkin.ts).
 * One wallet signature delegates a throwaway in-memory key; the QR then
 * self-rotates every ~40s signed by that key — no further wallet popups.
 * Message formats here MUST stay byte-identical with the server verifier.
 */

export const QR_ROTATE_SECONDS = 40;
const DELEGATION_HOURS = 4;

export interface Delegation {
  eventId: string;
  wallet: string;
  delegatePub: string;
  expiresAt: number;
  walletSig: string;
  secretKey: Uint8Array;
}

export function delegationMessage(
  wallet: string,
  delegate: string,
  eventId: string,
  expiresAt: number,
): string {
  return `SolTimy check-in key\nwallet: ${wallet}\nkey: ${delegate}\nevent: ${eventId}\nexpires: ${expiresAt}`;
}

/** One wallet popup: authorize an ephemeral key to present tickets for this event. */
export async function createDelegation(
  eventId: string,
  wallet: string,
  signMessage: (msg: string) => Promise<string>,
): Promise<Delegation> {
  const keypair = nacl.sign.keyPair();
  const delegatePub = bs58.encode(keypair.publicKey);
  const expiresAt = Math.floor(Date.now() / 1000) + DELEGATION_HOURS * 3600;
  const walletSig = await signMessage(delegationMessage(wallet, delegatePub, eventId, expiresAt));
  return { eventId, wallet, delegatePub, expiresAt, walletSig, secretKey: keypair.secretKey };
}

function toBase64Url(s: string): string {
  return btoa(s).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

/** Fresh rotating QR value; call again on every rotation tick. */
export function buildQrValue(d: Delegation, nftMint: string): string {
  const p = {
    e: d.eventId,
    w: d.wallet,
    m: nftMint,
    t: Math.floor(Date.now() / 1000),
    n: bs58.encode(nacl.randomBytes(6)),
  };
  const payloadMsg = `timy-checkin v1|${p.e}|${p.w}|${p.m}|${p.t}|${p.n}`;
  const sig = bs58.encode(nacl.sign.detached(new TextEncoder().encode(payloadMsg), d.secretKey));
  return toBase64Url(
    JSON.stringify({
      p,
      s: sig,
      c: { d: d.delegatePub, x: d.expiresAt, s: d.walletSig },
    }),
  );
}
