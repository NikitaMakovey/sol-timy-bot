import { createHash } from "node:crypto";
import {
  PublicKey,
  SystemProgram,
  TransactionInstruction,
  type Connection,
} from "@solana/web3.js";
import { env, MPL_CORE_PROGRAM_ID } from "../env.js";

/**
 * Off-chain mirror of the `timy_escrow` program interface
 * (docs/ARCHITECTURE-rust.md §1). Pure byte-level encoding with
 * @solana/web3.js only — no Anchor TS dependency. Every layout here is
 * asserted by scripts/integration-chain-events.ts.
 */

export const SALE_SEED = Buffer.from("sale", "utf8");
export const RECEIPT_SEED = Buffer.from("receipt", "utf8");
export const ORDER_REF_LEN = 32;

export const escrowProgramId = new PublicKey(env.escrowProgramId);
export const mplCoreProgramId = new PublicKey(MPL_CORE_PROGRAM_ID);

/* ------------------------------------------------------------------------ */
/* Anchor discriminators                                                     */
/* ------------------------------------------------------------------------ */

function sha256(data: string | Uint8Array): Buffer {
  return createHash("sha256").update(data).digest();
}

/** `sha256("<namespace>:<name>")[..8]` — Anchor's discriminator scheme. */
export function anchorDiscriminator(namespace: "global" | "account" | "event", name: string): Buffer {
  return sha256(`${namespace}:${name}`).subarray(0, 8);
}

export const SALE_ACCOUNT_DISCRIMINATOR = anchorDiscriminator("account", "Sale");
export const TICKET_PURCHASED_DISCRIMINATOR = anchorDiscriminator("event", "TicketPurchased");
export const TICKET_DEPOSITED_DISCRIMINATOR = anchorDiscriminator("event", "TicketDeposited");
export const TICKET_WITHDRAWN_DISCRIMINATOR = anchorDiscriminator("event", "TicketWithdrawn");
export const BUY_IX_DISCRIMINATOR = anchorDiscriminator("global", "buy");

/* ------------------------------------------------------------------------ */
/* Ids, seeds, PDAs                                                          */
/* ------------------------------------------------------------------------ */

/** `event_id = sha256(utf8(Event.id))` — 32 bytes. */
export function eventIdBytes(eventId: string): Buffer {
  return sha256(Buffer.from(eventId, "utf8"));
}

export function eventIdHex(eventId: string): string {
  return eventIdBytes(eventId).toString("hex");
}

/**
 * Sale PDA, seeds `[b"sale", host, event_id]`. Binding the host into the
 * address means nobody but the event's host can initialize its Sale.
 */
export function deriveSalePda(
  host: PublicKey,
  eventId: string,
  programId: PublicKey = escrowProgramId,
): [PublicKey, number] {
  return PublicKey.findProgramAddressSync([SALE_SEED, host.toBuffer(), eventIdBytes(eventId)], programId);
}

/** Receipt PDA, seeds `[b"receipt", sale, buyer]`. */
export function deriveReceiptPda(
  sale: PublicKey,
  buyer: PublicKey,
  programId: PublicKey = escrowProgramId,
): [PublicKey, number] {
  return PublicKey.findProgramAddressSync([RECEIPT_SEED, sale.toBuffer(), buyer.toBuffer()], programId);
}

/* ------------------------------------------------------------------------ */
/* order_ref                                                                  */
/* ------------------------------------------------------------------------ */

/**
 * `order_ref` = utf8 bytes of `Order.id`, zero-padded to 32. The HTTP API
 * carries it as lowercase hex (64 chars) — see `orderRefToHex`.
 */
export function encodeOrderRef(orderId: string): Buffer {
  const raw = Buffer.from(orderId, "utf8");
  if (raw.length === 0 || raw.length > ORDER_REF_LEN) {
    throw new RangeError(`order id must be 1..${ORDER_REF_LEN} utf8 bytes, got ${raw.length}`);
  }
  if (raw.includes(0)) throw new RangeError("order id must not contain NUL bytes");
  const out = Buffer.alloc(ORDER_REF_LEN);
  raw.copy(out);
  return out;
}

/** Inverse of `encodeOrderRef`; rejects non-canonical padding / invalid utf8. */
export function decodeOrderRef(bytes: Uint8Array): string {
  if (bytes.length !== ORDER_REF_LEN) {
    throw new RangeError(`order_ref must be ${ORDER_REF_LEN} bytes, got ${bytes.length}`);
  }
  const buf = Buffer.from(bytes);
  const end = buf.indexOf(0);
  const len = end === -1 ? ORDER_REF_LEN : end;
  if (len === 0) throw new RangeError("order_ref is empty");
  for (let i = len; i < ORDER_REF_LEN; i++) {
    if (buf[i] !== 0) throw new RangeError("order_ref has non-zero bytes after padding");
  }
  return new TextDecoder("utf-8", { fatal: true }).decode(buf.subarray(0, len));
}

export function orderRefToHex(orderId: string): string {
  return encodeOrderRef(orderId).toString("hex");
}

export function orderRefFromHex(hex: string): string {
  if (!/^[0-9a-fA-F]{64}$/.test(hex)) throw new RangeError("order_ref hex must be 64 hex chars");
  return decodeOrderRef(Buffer.from(hex, "hex"));
}

/* ------------------------------------------------------------------------ */
/* Borsh reader                                                               */
/* ------------------------------------------------------------------------ */

class Reader {
  private off = 0;
  constructor(private readonly buf: Buffer) {}
  private need(n: number): void {
    if (this.off + n > this.buf.length) {
      throw new RangeError(`buffer underflow: need ${n} bytes at ${this.off}, have ${this.buf.length}`);
    }
  }
  bytes(n: number): Buffer {
    this.need(n);
    const out = this.buf.subarray(this.off, this.off + n);
    this.off += n;
    return out;
  }
  pubkey(): PublicKey {
    return new PublicKey(this.bytes(32));
  }
  u8(): number {
    this.need(1);
    return this.buf.readUInt8(this.off++);
  }
  bool(): boolean {
    const v = this.u8();
    if (v > 1) throw new RangeError(`invalid bool byte ${v}`);
    return v === 1;
  }
  u16(): number {
    this.need(2);
    const v = this.buf.readUInt16LE(this.off);
    this.off += 2;
    return v;
  }
  u32(): number {
    this.need(4);
    const v = this.buf.readUInt32LE(this.off);
    this.off += 4;
    return v;
  }
  u64(): bigint {
    this.need(8);
    const v = this.buf.readBigUInt64LE(this.off);
    this.off += 8;
    return v;
  }
}

function expectDiscriminator(buf: Buffer, disc: Buffer, what: string): Reader {
  if (buf.length < 8 || !buf.subarray(0, 8).equals(disc)) {
    throw new RangeError(`not a ${what} (discriminator mismatch)`);
  }
  const r = new Reader(buf);
  r.bytes(8);
  return r;
}

/* ------------------------------------------------------------------------ */
/* Sale account                                                               */
/* ------------------------------------------------------------------------ */

export interface SaleAccount {
  host: string;
  payout: string;
  collection: string;
  eventIdHex: string;
  priceLamports: bigint;
  maxPerWallet: number;
  listed: number;
  sold: number;
  withdrawn: number;
  paused: boolean;
  bump: number;
}

export function decodeSaleAccount(data: Uint8Array): SaleAccount {
  const r = expectDiscriminator(Buffer.from(data), SALE_ACCOUNT_DISCRIMINATOR, "Sale account");
  return {
    host: r.pubkey().toBase58(),
    payout: r.pubkey().toBase58(),
    collection: r.pubkey().toBase58(),
    eventIdHex: r.bytes(32).toString("hex"),
    priceLamports: r.u64(),
    maxPerWallet: r.u16(),
    listed: r.u32(),
    sold: r.u32(),
    withdrawn: r.u32(),
    paused: r.bool(),
    bump: r.u8(),
  };
}

/** Reads the Sale PDA; `null` if it does not exist (yet) or is not a program-owned Sale. */
export async function fetchSaleAccount(
  connection: Connection,
  sale: PublicKey,
  programId: PublicKey = escrowProgramId,
): Promise<SaleAccount | null> {
  const info = await connection.getAccountInfo(sale, "confirmed");
  if (!info || !info.owner.equals(programId)) return null;
  try {
    return decodeSaleAccount(info.data);
  } catch {
    return null;
  }
}

/* ------------------------------------------------------------------------ */
/* Events (Anchor emit! → "Program data: <base64>")                           */
/* ------------------------------------------------------------------------ */

export interface TicketPurchasedEvent {
  sale: string;
  eventIdHex: string;
  asset: string;
  buyer: string;
  payout: string;
  priceLamports: bigint;
  /** decoded `order_ref`, or `null` if the bytes are not a canonical order id */
  orderId: string | null;
  orderRefHex: string;
  sold: number;
}

export function decodeTicketPurchased(data: Uint8Array): TicketPurchasedEvent {
  const r = expectDiscriminator(Buffer.from(data), TICKET_PURCHASED_DISCRIMINATOR, "TicketPurchased event");
  const sale = r.pubkey().toBase58();
  const eventIdHexV = r.bytes(32).toString("hex");
  const asset = r.pubkey().toBase58();
  const buyer = r.pubkey().toBase58();
  const payout = r.pubkey().toBase58();
  const priceLamports = r.u64();
  const orderRef = Buffer.from(r.bytes(32));
  const sold = r.u32();
  let orderId: string | null = null;
  try {
    orderId = decodeOrderRef(orderRef);
  } catch {
    orderId = null;
  }
  return {
    sale,
    eventIdHex: eventIdHexV,
    asset,
    buyer,
    payout,
    priceLamports,
    orderId,
    orderRefHex: orderRef.toString("hex"),
    sold,
  };
}

/** Encoder counterpart (used by tests to build realistic log fixtures). */
export function encodeTicketPurchased(ev: Omit<TicketPurchasedEvent, "orderId">): Buffer {
  const price = Buffer.alloc(8);
  price.writeBigUInt64LE(ev.priceLamports);
  const sold = Buffer.alloc(4);
  sold.writeUInt32LE(ev.sold);
  return Buffer.concat([
    TICKET_PURCHASED_DISCRIMINATOR,
    new PublicKey(ev.sale).toBuffer(),
    Buffer.from(ev.eventIdHex, "hex"),
    new PublicKey(ev.asset).toBuffer(),
    new PublicKey(ev.buyer).toBuffer(),
    new PublicKey(ev.payout).toBuffer(),
    price,
    Buffer.from(ev.orderRefHex, "hex"),
    sold,
  ]);
}

const INVOKE_RE = /^Program (\S+) invoke \[\d+\]$/;
const EXIT_RE = /^Program (\S+) (?:success$|failed)/;
const DATA_PREFIX = "Program data: ";

/**
 * Returns the raw payloads of every `Program data:` line logged while
 * `programId` was the *executing* program (tracks the invoke stack, so data
 * logged by CPI callees such as mpl-core is never attributed to the escrow).
 */
export function extractProgramData(logs: readonly string[], programId: PublicKey = escrowProgramId): Buffer[] {
  const pid = programId.toBase58();
  const stack: string[] = [];
  const out: Buffer[] = [];
  for (const line of logs) {
    const inv = INVOKE_RE.exec(line);
    if (inv) {
      stack.push(inv[1]!);
      continue;
    }
    const exit = EXIT_RE.exec(line);
    if (exit) {
      // Pop only the frame that is actually returning (same rule as the Rust
      // client and the indexer): a program printing e.g. `msg!("success")`
      // produces `Program log: success`, which must not unwind the stack.
      if (stack[stack.length - 1] === exit[1]) stack.pop();
      continue;
    }
    if (line.startsWith(DATA_PREFIX) && stack[stack.length - 1] === pid) {
      const parts = line.slice(DATA_PREFIX.length).trim().split(/\s+/).filter(Boolean);
      out.push(Buffer.concat(parts.map((p) => Buffer.from(p, "base64"))));
    }
  }
  return out;
}

/** All `TicketPurchased` events emitted by the escrow program in a tx's logs. */
export function ticketPurchasedFromLogs(
  logs: readonly string[],
  programId: PublicKey = escrowProgramId,
): TicketPurchasedEvent[] {
  const out: TicketPurchasedEvent[] = [];
  for (const data of extractProgramData(logs, programId)) {
    if (data.length < 8 || !data.subarray(0, 8).equals(TICKET_PURCHASED_DISCRIMINATOR)) continue;
    out.push(decodeTicketPurchased(data));
  }
  return out;
}

export interface ConfirmedTxLogs {
  /** `meta.err` — non-null means the tx failed and emitted nothing durable */
  err: unknown;
  logs: string[];
  slot: number;
}

/** Fetches a tx's logs at `confirmed`, retrying briefly while it propagates. */
export async function fetchTxLogs(
  connection: Connection,
  signature: string,
  attempts = 4,
  delayMs = 1500,
): Promise<ConfirmedTxLogs | null> {
  for (let i = 0; i < attempts; i++) {
    const tx = await connection.getTransaction(signature, {
      commitment: "confirmed",
      maxSupportedTransactionVersion: 0,
    });
    if (tx) return { err: tx.meta?.err ?? null, logs: tx.meta?.logMessages ?? [], slot: tx.slot };
    if (i < attempts - 1) await new Promise((r) => setTimeout(r, delayMs));
  }
  return null;
}

/* ------------------------------------------------------------------------ */
/* buy instruction                                                            */
/* ------------------------------------------------------------------------ */

export function buildBuyInstruction(params: {
  buyer: PublicKey;
  sale: PublicKey;
  payout: PublicKey;
  collection: PublicKey;
  asset: PublicKey;
  orderId: string;
  /** Most the buyer agrees to pay; `buy` fails with PriceChanged (6008) above it. */
  maxPriceLamports: bigint;
  programId?: PublicKey;
}): TransactionInstruction {
  if (params.maxPriceLamports < 0n || params.maxPriceLamports > 0xffff_ffff_ffff_ffffn) {
    throw new RangeError("maxPriceLamports must fit in u64");
  }
  const maxPrice = Buffer.alloc(8);
  maxPrice.writeBigUInt64LE(params.maxPriceLamports);
  const programId = params.programId ?? escrowProgramId;
  const [receipt] = deriveReceiptPda(params.sale, params.buyer, programId);
  return new TransactionInstruction({
    programId,
    keys: [
      { pubkey: params.buyer, isSigner: true, isWritable: true },
      { pubkey: params.sale, isSigner: false, isWritable: true },
      { pubkey: params.payout, isSigner: false, isWritable: true },
      { pubkey: params.collection, isSigner: false, isWritable: false },
      { pubkey: params.asset, isSigner: false, isWritable: true },
      { pubkey: receipt, isSigner: false, isWritable: true },
      { pubkey: mplCoreProgramId, isSigner: false, isWritable: false },
      { pubkey: SystemProgram.programId, isSigner: false, isWritable: false },
    ],
    data: Buffer.concat([BUY_IX_DISCRIMINATOR, encodeOrderRef(params.orderId), maxPrice]),
  });
}

/** JSON shape of an instruction for API responses (client rebuilds it 1:1). */
export function instructionJson(ix: TransactionInstruction) {
  return {
    programId: ix.programId.toBase58(),
    keys: ix.keys.map((k) => ({ pubkey: k.pubkey.toBase58(), isSigner: k.isSigner, isWritable: k.isWritable })),
    data: ix.data.toString("base64"),
  };
}
