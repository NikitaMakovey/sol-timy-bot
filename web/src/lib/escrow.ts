import { Buffer } from "buffer";
import bs58 from "bs58";
import {
  PublicKey,
  SystemProgram,
  TransactionInstruction,
  type AccountMeta,
  type Connection,
} from "@solana/web3.js";

/**
 * Client for the `timy_escrow` on-chain program (docs/ARCHITECTURE-rust.md §1).
 *
 * Pure module: no React, no app config, no network side effects at import
 * time — so it runs unchanged in the browser and under `node --test`
 * (web/test/escrow.test.ts). Everything that is a byte-level contract with the
 * Rust program (discriminators, seeds, borsh layouts, account order) lives
 * here and nowhere else.
 */

// ---------------------------------------------------------------------------
// Program ids
// ---------------------------------------------------------------------------

export const DEFAULT_ESCROW_PROGRAM_ID = "8M89GNxqsGKevFWS1CfwsGgcq3iQnon28yKzajYRz8UV";

/** Overridable per deployment (e.g. a local test-validator build). */
export const ESCROW_PROGRAM_ID = new PublicKey(
  import.meta.env?.VITE_ESCROW_PROGRAM_ID || DEFAULT_ESCROW_PROGRAM_ID,
);

export const MPL_CORE_PROGRAM_ID = new PublicKey("CoREENxT6tW1HoK8ypY1SxRMZTcVPm7R94rH4PZNhX7d");

// ---------------------------------------------------------------------------
// Anchor discriminators: sha256("<namespace>:<name>")[..8]
// Precomputed so instruction building stays synchronous; verified against
// WebCrypto by `verifyDiscriminators()` (run in tests and once at runtime).
// ---------------------------------------------------------------------------

export const IX_DISCRIMINATORS = {
  create_sale: Uint8Array.from([137, 197, 124, 245, 254, 35, 17, 12]),
  update_sale: Uint8Array.from([151, 247, 21, 75, 228, 124, 195, 19]),
  deposit: Uint8Array.from([242, 35, 198, 137, 82, 225, 242, 182]),
  buy: Uint8Array.from([102, 6, 61, 18, 1, 218, 235, 234]),
  withdraw: Uint8Array.from([183, 18, 70, 156, 148, 109, 161, 34]),
} as const;

export const ACCOUNT_DISCRIMINATORS = {
  Sale: Uint8Array.from([202, 64, 232, 171, 178, 172, 34, 183]),
  Receipt: Uint8Array.from([39, 154, 73, 106, 80, 102, 145, 153]),
} as const;

export const EVENT_DISCRIMINATORS = {
  TicketPurchased: Uint8Array.from([108, 59, 246, 95, 84, 145, 13, 71]),
  TicketDeposited: Uint8Array.from([49, 131, 99, 22, 189, 242, 218, 111]),
  TicketWithdrawn: Uint8Array.from([192, 161, 98, 66, 123, 166, 12, 72]),
} as const;

export type EscrowInstruction = keyof typeof IX_DISCRIMINATORS;

// ---------------------------------------------------------------------------
// ===== ACCOUNT ORDER — MUST MATCH the program's Anchor `#[derive(Accounts)]`
// structs field-for-field (escrow/programs/timy-escrow/src/instructions/*.rs)
// and escrow/client/src/lib.rs. Cross-checked against both on 2026-12-08.
// Any reorder on the Rust side silently breaks every client tx, so this is
// the ONE place the order is written down; builders below are driven by it.
// Flags: s = signer, w = writable (Anchor `mut` / `init` / `init_if_needed`).
// ---------------------------------------------------------------------------

interface AccountSpec {
  readonly name: string;
  readonly signer: boolean;
  readonly writable: boolean;
}

const acc = (name: string, flags: "" | "w" | "s" | "sw" = ""): AccountSpec => ({
  name,
  signer: flags.includes("s"),
  writable: flags.includes("w"),
});

/** deposit and withdraw share one struct shape (asset moves host ↔ Sale PDA). */
const ASSET_MOVE_ORDER = [
  acc("host", "sw"),
  acc("sale", "w"),
  acc("collection"),
  acc("asset", "w"),
  acc("mpl_core_program"),
  acc("system_program"),
] as const;

export const ACCOUNT_ORDER = {
  create_sale: [acc("host", "sw"), acc("payout"), acc("collection"), acc("sale", "w"), acc("system_program")],
  update_sale: [acc("host", "s"), acc("sale", "w")],
  deposit: ASSET_MOVE_ORDER,
  withdraw: ASSET_MOVE_ORDER,
  buy: [
    acc("buyer", "sw"),
    acc("sale", "w"),
    acc("payout", "w"),
    acc("collection"),
    acc("asset", "w"),
    acc("receipt", "w"),
    acc("mpl_core_program"),
    acc("system_program"),
  ],
} as const satisfies Record<EscrowInstruction, readonly AccountSpec[]>;
// ===== END ACCOUNT ORDER ====================================================

function accountMetas(ix: EscrowInstruction, keys: Record<string, PublicKey>): AccountMeta[] {
  return ACCOUNT_ORDER[ix].map((spec) => {
    const pubkey = keys[spec.name];
    if (!pubkey) throw new Error(`${ix}: missing account "${spec.name}"`);
    return { pubkey, isSigner: spec.signer, isWritable: spec.writable };
  });
}

// ---------------------------------------------------------------------------
// Hashing (WebCrypto — available in browsers on secure origins and in Node ≥ 19)
// ---------------------------------------------------------------------------

export async function sha256(data: Uint8Array | string): Promise<Uint8Array> {
  const subtle = globalThis.crypto?.subtle;
  if (!subtle) {
    throw new Error("WebCrypto is unavailable — open the app over HTTPS (or localhost) to use escrow sales");
  }
  const bytes = typeof data === "string" ? new TextEncoder().encode(data) : data;
  return new Uint8Array(await subtle.digest("SHA-256", bytes as BufferSource));
}

export async function anchorDiscriminator(
  namespace: "global" | "account" | "event",
  name: string,
): Promise<Uint8Array> {
  return (await sha256(`${namespace}:${name}`)).slice(0, 8);
}

/** Throws if any precomputed discriminator differs from sha256 of its preimage. */
export async function verifyDiscriminators(): Promise<void> {
  const checks: Array<[Uint8Array, "global" | "account" | "event", string]> = [
    ...Object.entries(IX_DISCRIMINATORS).map(([n, d]) => [d, "global", n] as [Uint8Array, "global", string]),
    ...Object.entries(ACCOUNT_DISCRIMINATORS).map(([n, d]) => [d, "account", n] as [Uint8Array, "account", string]),
    ...Object.entries(EVENT_DISCRIMINATORS).map(([n, d]) => [d, "event", n] as [Uint8Array, "event", string]),
  ];
  for (const [expected, ns, name] of checks) {
    const actual = await anchorDiscriminator(ns, name);
    if (!bytesEqual(actual, expected)) {
      throw new Error(`discriminator mismatch for ${ns}:${name}`);
    }
  }
}

/** `event_id` of the Sale PDA: sha256(utf8(server Event.id)). */
export async function eventIdFor(serverEventId: string): Promise<Uint8Array> {
  return sha256(serverEventId);
}

// ---------------------------------------------------------------------------
// PDAs
// ---------------------------------------------------------------------------

const SALE_SEED = new TextEncoder().encode("sale");
const RECEIPT_SEED = new TextEncoder().encode("receipt");

/** Sale PDA, seeds `[b"sale", host, event_id]` (host-bound: no squatting). */
export function findSalePda(host: PublicKey, eventId: Uint8Array, programId = ESCROW_PROGRAM_ID): [PublicKey, number] {
  assertLen(eventId, 32, "event_id");
  return PublicKey.findProgramAddressSync([SALE_SEED, host.toBytes(), eventId], programId);
}

export function findReceiptPda(
  sale: PublicKey,
  buyer: PublicKey,
  programId = ESCROW_PROGRAM_ID,
): [PublicKey, number] {
  return PublicKey.findProgramAddressSync([RECEIPT_SEED, sale.toBytes(), buyer.toBytes()], programId);
}

// ---------------------------------------------------------------------------
// Borsh (hand-rolled; little-endian, Option = 0 | 1 + value)
// ---------------------------------------------------------------------------

class BorshWriter {
  private parts: number[] = [];

  bytes(b: Uint8Array): this {
    for (const x of b) this.parts.push(x);
    return this;
  }
  u8(v: number): this {
    if (!Number.isInteger(v) || v < 0 || v > 0xff) throw new RangeError(`u8 out of range: ${v}`);
    this.parts.push(v);
    return this;
  }
  bool(v: boolean): this {
    return this.u8(v ? 1 : 0);
  }
  u16(v: number): this {
    if (!Number.isInteger(v) || v < 0 || v > 0xffff) throw new RangeError(`u16 out of range: ${v}`);
    return this.u8(v & 0xff).u8(v >>> 8);
  }
  u64(v: bigint): this {
    if (v < 0n || v > 0xffff_ffff_ffff_ffffn) throw new RangeError(`u64 out of range: ${v}`);
    const b = new Uint8Array(8);
    new DataView(b.buffer).setBigUint64(0, v, true);
    return this.bytes(b);
  }
  option<T>(v: T | null | undefined, write: (w: this, v: T) => void): this {
    if (v === null || v === undefined) return this.u8(0);
    this.u8(1);
    write(this, v);
    return this;
  }
  done(): Uint8Array {
    return Uint8Array.from(this.parts);
  }
}

/** `order_ref`: utf8 of the server Order.id, zero-padded to 32 bytes. */
export function encodeOrderRef(orderId: string): Uint8Array {
  const utf8 = new TextEncoder().encode(orderId);
  if (utf8.length === 0 || utf8.length > 32) {
    throw new RangeError(`order id must be 1..32 utf8 bytes, got ${utf8.length}`);
  }
  if (utf8.includes(0)) throw new RangeError("order id must not contain NUL bytes");
  const out = new Uint8Array(32);
  out.set(utf8);
  return out;
}

export function decodeOrderRef(ref: Uint8Array): string {
  assertLen(ref, 32, "order_ref");
  const end = ref.indexOf(0);
  return new TextDecoder().decode(end === -1 ? ref : ref.subarray(0, end));
}

/**
 * `order_ref` bytes for a server order. The server sends the 32 bytes as
 * 64-char hex (`orderRefEncoding: "hex"`); a raw order id is accepted too.
 * Either way the result must be exactly encodeOrderRef(orderId), so a server
 * can never make the buyer sign for a different order.
 */
export function orderRefForOrder(orderId: string, orderRef?: string, encoding?: "hex" | "utf8"): Uint8Array {
  const expected = encodeOrderRef(orderId);
  if (orderRef === undefined) return expected;
  const isHex = encoding === "hex" || (encoding === undefined && /^[0-9a-f]{64}$/i.test(orderRef));
  const got = isHex ? fromHex(orderRef) : encodeOrderRef(orderRef);
  if (!bytesEqual(got, expected)) throw new Error("order_ref from the server does not match the order id");
  return expected;
}

export interface CreateSaleArgs {
  eventId: Uint8Array;
  priceLamports: bigint;
  /** 0 = unlimited */
  maxPerWallet: number;
}

export interface UpdateSaleArgs {
  priceLamports?: bigint | null;
  maxPerWallet?: number | null;
  paused?: boolean | null;
}

export function encodeCreateSaleData(a: CreateSaleArgs): Uint8Array {
  assertLen(a.eventId, 32, "event_id");
  return new BorshWriter()
    .bytes(IX_DISCRIMINATORS.create_sale)
    .bytes(a.eventId)
    .u64(a.priceLamports)
    .u16(a.maxPerWallet)
    .done();
}

export function encodeUpdateSaleData(a: UpdateSaleArgs): Uint8Array {
  return new BorshWriter()
    .bytes(IX_DISCRIMINATORS.update_sale)
    .option(a.priceLamports, (w, v) => w.u64(v))
    .option(a.maxPerWallet, (w, v) => w.u16(v))
    .option(a.paused, (w, v) => w.bool(v))
    .done();
}

/** `buy(order_ref: [u8;32], max_price_lamports: u64)`. */
export function encodeBuyData(orderRef: Uint8Array, maxPriceLamports: bigint): Uint8Array {
  assertLen(orderRef, 32, "order_ref");
  return new BorshWriter().bytes(IX_DISCRIMINATORS.buy).bytes(orderRef).u64(maxPriceLamports).done();
}

// ---------------------------------------------------------------------------
// Instruction builders
// ---------------------------------------------------------------------------

function ix(
  name: EscrowInstruction,
  keys: Record<string, PublicKey>,
  data: Uint8Array,
  programId: PublicKey,
): TransactionInstruction {
  return new TransactionInstruction({
    programId,
    keys: accountMetas(name, keys),
    data: Buffer.from(data),
  });
}

export function createSaleIx(p: {
  host: PublicKey;
  payout: PublicKey;
  collection: PublicKey;
  eventId: Uint8Array;
  priceLamports: bigint;
  maxPerWallet: number;
  programId?: PublicKey;
}): TransactionInstruction {
  const programId = p.programId ?? ESCROW_PROGRAM_ID;
  const [sale] = findSalePda(p.host, p.eventId, programId);
  return ix(
    "create_sale",
    {
      host: p.host,
      payout: p.payout,
      collection: p.collection,
      sale,
      system_program: SystemProgram.programId,
    },
    encodeCreateSaleData(p),
    programId,
  );
}

export function updateSaleIx(
  p: { host: PublicKey; sale: PublicKey; programId?: PublicKey } & UpdateSaleArgs,
): TransactionInstruction {
  return ix("update_sale", { host: p.host, sale: p.sale }, encodeUpdateSaleData(p), p.programId ?? ESCROW_PROGRAM_ID);
}

interface AssetMoveParams {
  host: PublicKey;
  sale: PublicKey;
  asset: PublicKey;
  collection: PublicKey;
  programId?: PublicKey;
}

function assetMoveKeys(p: AssetMoveParams): Record<string, PublicKey> {
  return {
    host: p.host,
    sale: p.sale,
    asset: p.asset,
    collection: p.collection,
    mpl_core_program: MPL_CORE_PROGRAM_ID,
    system_program: SystemProgram.programId,
  };
}

export function depositIx(p: AssetMoveParams): TransactionInstruction {
  return ix("deposit", assetMoveKeys(p), IX_DISCRIMINATORS.deposit, p.programId ?? ESCROW_PROGRAM_ID);
}

export function withdrawIx(p: AssetMoveParams): TransactionInstruction {
  return ix("withdraw", assetMoveKeys(p), IX_DISCRIMINATORS.withdraw, p.programId ?? ESCROW_PROGRAM_ID);
}

export function buyIx(p: {
  buyer: PublicKey;
  sale: PublicKey;
  payout: PublicKey;
  asset: PublicKey;
  collection: PublicKey;
  orderRef: Uint8Array;
  /** The quoted price: the program refuses to charge more (PriceChanged). */
  maxPriceLamports: bigint;
  programId?: PublicKey;
}): TransactionInstruction {
  const programId = p.programId ?? ESCROW_PROGRAM_ID;
  const [receipt] = findReceiptPda(p.sale, p.buyer, programId);
  return ix(
    "buy",
    {
      buyer: p.buyer,
      sale: p.sale,
      receipt,
      payout: p.payout,
      asset: p.asset,
      collection: p.collection,
      mpl_core_program: MPL_CORE_PROGRAM_ID,
      system_program: SystemProgram.programId,
    },
    encodeBuyData(p.orderRef, p.maxPriceLamports),
    programId,
  );
}

// ---------------------------------------------------------------------------
// Account decoding
// ---------------------------------------------------------------------------

class BorshReader {
  private readonly buf: Uint8Array;
  private readonly view: DataView;
  offset = 0;

  constructor(buf: Uint8Array) {
    this.buf = buf;
    this.view = new DataView(buf.buffer, buf.byteOffset, buf.byteLength);
  }
  private need(n: number): void {
    if (this.offset + n > this.buf.length) throw new RangeError("account data too short");
  }
  bytes(n: number): Uint8Array {
    this.need(n);
    const out = this.buf.slice(this.offset, this.offset + n);
    this.offset += n;
    return out;
  }
  u8(): number {
    this.need(1);
    return this.buf[this.offset++];
  }
  bool(): boolean {
    const v = this.u8();
    if (v > 1) throw new RangeError(`invalid bool byte ${v}`);
    return v === 1;
  }
  u16(): number {
    this.need(2);
    const v = this.view.getUint16(this.offset, true);
    this.offset += 2;
    return v;
  }
  u32(): number {
    this.need(4);
    const v = this.view.getUint32(this.offset, true);
    this.offset += 4;
    return v;
  }
  u64(): bigint {
    this.need(8);
    const v = this.view.getBigUint64(this.offset, true);
    this.offset += 8;
    return v;
  }
  pubkey(): PublicKey {
    return new PublicKey(this.bytes(32));
  }
  string(): string {
    return new TextDecoder().decode(this.bytes(this.u32()));
  }
}

export interface SaleAccount {
  host: PublicKey;
  payout: PublicKey;
  collection: PublicKey;
  eventId: Uint8Array;
  priceLamports: bigint;
  maxPerWallet: number;
  listed: number;
  sold: number;
  withdrawn: number;
  paused: boolean;
  bump: number;
}

/** Sale account incl. the 8-byte Anchor discriminator. */
export function decodeSale(data: Uint8Array): SaleAccount {
  const r = new BorshReader(data);
  if (!bytesEqual(r.bytes(8), ACCOUNT_DISCRIMINATORS.Sale)) throw new Error("not a timy_escrow Sale account");
  return {
    host: r.pubkey(),
    payout: r.pubkey(),
    collection: r.pubkey(),
    eventId: r.bytes(32),
    priceLamports: r.u64(),
    maxPerWallet: r.u16(),
    listed: r.u32(),
    sold: r.u32(),
    withdrawn: r.u32(),
    paused: r.bool(),
    bump: r.u8(),
  };
}

/** Units currently held by the Sale PDA according to its own counters. */
export function saleRemaining(s: SaleAccount): number {
  return Math.max(0, s.listed - s.sold - s.withdrawn);
}

export interface ReceiptAccount {
  sale: PublicKey;
  buyer: PublicKey;
  count: number;
  bump: number;
}

export function decodeReceipt(data: Uint8Array): ReceiptAccount {
  const r = new BorshReader(data);
  if (!bytesEqual(r.bytes(8), ACCOUNT_DISCRIMINATORS.Receipt)) throw new Error("not a timy_escrow Receipt account");
  return { sale: r.pubkey(), buyer: r.pubkey(), count: r.u16(), bump: r.u8() };
}

export async function fetchSale(connection: Connection, sale: PublicKey): Promise<SaleAccount | null> {
  const info = await connection.getAccountInfo(sale, "confirmed");
  if (!info) return null;
  if (!info.owner.equals(ESCROW_PROGRAM_ID)) throw new Error("Sale account is not owned by the escrow program");
  return decodeSale(info.data);
}

export async function fetchReceipt(
  connection: Connection,
  sale: PublicKey,
  buyer: PublicKey,
): Promise<ReceiptAccount | null> {
  const [receipt] = findReceiptPda(sale, buyer);
  const info = await connection.getAccountInfo(receipt, "confirmed");
  return info ? decodeReceipt(info.data) : null;
}

// --- Metaplex Core (borsh, no discriminator prefix) ---

export const CORE_KEY_ASSET_V1 = 1;
export const CORE_KEY_COLLECTION_V1 = 5;
const UA_COLLECTION = 2;

export interface CoreAsset {
  id: string;
  owner: PublicKey;
  updateAuthority:
    | { kind: "none" }
    | { kind: "address"; address: PublicKey }
    | { kind: "collection"; address: PublicKey };
  name: string;
  uri: string;
}

export function decodeCoreAsset(id: string, data: Uint8Array): CoreAsset {
  const r = new BorshReader(data);
  const key = r.u8();
  if (key !== CORE_KEY_ASSET_V1) throw new Error(`not a Core AssetV1 (key=${key})`);
  const owner = r.pubkey();
  const tag = r.u8();
  let updateAuthority: CoreAsset["updateAuthority"];
  if (tag === 0) updateAuthority = { kind: "none" };
  else if (tag === 1) updateAuthority = { kind: "address", address: r.pubkey() };
  else if (tag === UA_COLLECTION) updateAuthority = { kind: "collection", address: r.pubkey() };
  else throw new Error(`invalid update_authority tag ${tag}`);
  return { id, owner, updateAuthority, name: r.string(), uri: r.string() };
}

export interface CoreCollection {
  updateAuthority: PublicKey;
  name: string;
  uri: string;
  numMinted: number;
  currentSize: number;
}

export function decodeCoreCollection(data: Uint8Array): CoreCollection {
  const r = new BorshReader(data);
  const key = r.u8();
  if (key !== CORE_KEY_COLLECTION_V1) throw new Error(`not a Core CollectionV1 (key=${key})`);
  return {
    updateAuthority: r.pubkey(),
    name: r.string(),
    uri: r.string(),
    numMinted: r.u32(),
    currentSize: r.u32(),
  };
}

export async function fetchCoreCollection(
  connection: Connection,
  collection: PublicKey,
): Promise<CoreCollection | null> {
  const info = await connection.getAccountInfo(collection, "confirmed");
  if (!info || !info.owner.equals(MPL_CORE_PROGRAM_ID)) return null;
  try {
    return decodeCoreCollection(info.data);
  } catch {
    return null;
  }
}

/** getProgramAccounts filters: Core AssetV1 owned by `owner` inside `collection`. */
export function coreAssetFilters(owner: PublicKey, collection: PublicKey) {
  const uaCollection = new Uint8Array(33);
  uaCollection[0] = UA_COLLECTION;
  uaCollection.set(collection.toBytes(), 1);
  return [
    { memcmp: { offset: 0, bytes: bs58.encode(Uint8Array.of(CORE_KEY_ASSET_V1)) } },
    { memcmp: { offset: 1, bytes: owner.toBase58() } },
    { memcmp: { offset: 33, bytes: bs58.encode(uaCollection) } },
  ];
}

/** Core assets of `collection` owned by `owner` (wallet or Sale PDA), sorted by name. */
export async function fetchCoreAssetsOwnedBy(
  connection: Connection,
  owner: PublicKey,
  collection: PublicKey,
): Promise<CoreAsset[]> {
  const accounts = await connection.getProgramAccounts(MPL_CORE_PROGRAM_ID, {
    commitment: "confirmed",
    filters: coreAssetFilters(owner, collection),
  });
  return accounts
    .map(({ pubkey, account }) => decodeCoreAsset(pubkey.toBase58(), account.data))
    .sort((a, b) => a.name.localeCompare(b.name, undefined, { numeric: true }));
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/** Anchor custom errors, 6000+ in declaration order (contract §1 Errors). */
export const ESCROW_ERRORS = [
  { code: 6000, name: "Paused", message: "Sales for this event are paused by the host." },
  { code: 6001, name: "WrongCollection", message: "This NFT is not part of the event's collection." },
  { code: 6002, name: "AssetNotInSale", message: "This ticket is no longer held by the escrow — it may have just sold." },
  { code: 6003, name: "NotHost", message: "Only the event host can do this." },
  { code: 6004, name: "WalletLimitReached", message: "You have reached the ticket limit per wallet for this event." },
  { code: 6005, name: "InvalidCollection", message: "The collection is not a Core collection controlled by the host." },
  { code: 6006, name: "InvalidAsset", message: "The NFT is not a valid Core asset." },
  { code: 6007, name: "MathOverflow", message: "Counter overflow in the escrow program." },
  { code: 6008, name: "PriceChanged", message: "The ticket price changed after you were quoted. Nothing was charged — please review the new price." },
  { code: 6009, name: "FreeSaleNeedsLimit", message: "A free sale needs a per-wallet limit of at least 1." },
  { code: 6010, name: "ForbiddenPlugin", message: "This collection or NFT has a permanent delegate or transfer hook and cannot be sold through escrow." },
  { code: 6011, name: "AssetNotOwnedByHost", message: "Only NFTs owned by the host wallet can be deposited." },
] as const;

export type EscrowErrorName = (typeof ESCROW_ERRORS)[number]["name"];

export function escrowErrorByCode(code: number) {
  return ESCROW_ERRORS.find((e) => e.code === code) ?? null;
}

/**
 * Pull a custom program error code out of whatever a wallet / RPC threw or
 * returned (`{InstructionError:[i,{Custom:n}]}`, "custom program error: 0x1770"
 * log/message strings, Anchor "Error Number: 6004" logs).
 */
export function extractCustomErrorCode(err: unknown): number | null {
  const seen = new Set<unknown>();
  const visit = (v: unknown): number | null => {
    if (v === null || v === undefined || seen.has(v)) return null;
    if (typeof v === "string") {
      const hex = /custom program error: (0x[0-9a-f]+)/i.exec(v);
      if (hex) return parseInt(hex[1], 16);
      const num = /Error Number: (\d+)/.exec(v);
      if (num) return Number(num[1]);
      return null;
    }
    if (typeof v !== "object") return null;
    seen.add(v);
    if ("Custom" in v && typeof (v as { Custom: unknown }).Custom === "number") {
      return (v as { Custom: number }).Custom;
    }
    const values = Array.isArray(v)
      ? v
      : [
          ...Object.values(v as Record<string, unknown>),
          (v as { message?: unknown }).message,
          (v as { logs?: unknown }).logs,
          (v as { cause?: unknown }).cause,
        ];
    for (const x of values) {
      const r = visit(x);
      if (r !== null) return r;
    }
    return null;
  };
  return visit(err);
}

/** Human-readable explanation for an escrow tx failure, or null if unknown. */
export function describeEscrowError(err: unknown): string | null {
  const code = extractCustomErrorCode(err);
  return code === null ? null : (escrowErrorByCode(code)?.message ?? null);
}

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

function assertLen(b: Uint8Array, n: number, what: string): void {
  if (b.length !== n) throw new RangeError(`${what} must be ${n} bytes, got ${b.length}`);
}

export function bytesEqual(a: Uint8Array, b: Uint8Array): boolean {
  return a.length === b.length && a.every((x, i) => x === b[i]);
}

export function toHex(b: Uint8Array): string {
  return Array.from(b, (x) => x.toString(16).padStart(2, "0")).join("");
}

export function fromHex(hex: string): Uint8Array {
  if (!/^(?:[0-9a-f]{2})*$/i.test(hex)) throw new Error("invalid hex");
  return Uint8Array.from(hex.match(/../g) ?? [], (h) => parseInt(h, 16));
}
