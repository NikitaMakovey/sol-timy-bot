/**
 * Server integration test for the Rust-side contract (docs/ARCHITECTURE-rust.md §3):
 *   indexer webhook (HMAC, dedupe, payment, escrow_purchase, reverted),
 *   escrow order flow (+ /confirm log-decoding fallback), indexer-backed
 *   ownership reads, and the byte-level escrow encodings (PDAs, order_ref,
 *   Sale account, TicketPurchased).
 *
 * Fully hermetic: temp SQLite DB (migrated with `prisma migrate deploy`), an
 * in-process stub indexer HTTP server, the Fastify app built in-process with
 * chain side effects injected via `buildApp({ services })`, and RPC_URL
 * pointed at a closed port so any accidental chain call fails loudly.
 *
 *   npm run test:chain-events -w server
 */
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import fs from "node:fs";
import http from "node:http";
import type { AddressInfo } from "node:net";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { Keypair, PublicKey } from "@solana/web3.js";

const serverRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "timy-chain-events-"));
const WEBHOOK_SECRET = "test-webhook-secret-" + randomBytes(8).toString("hex");
const API_TOKEN = "test-indexer-token";
const treasuryKp = Keypair.generate();

/* ------------------------------------------------------------------ */
/* Stub indexer                                                         */
/* ------------------------------------------------------------------ */

interface Dto {
  id: string;
  name: string;
  image: null;
  owner: string;
  collection: string;
  standard: "core";
  compressed: false;
  programmable: false;
  slot: number;
}
const stub = {
  assets: new Map<string, Dto>(),
  watchCalls: [] as Array<{ auth: string | undefined; body: { addresses?: string[]; collections?: string[] } }>,
  failAssets: new Set<string>(),
  /** collections the stub reports as watched + snapshotted */
  synced: new Set<string>(),
  statusCalls: 0,
  hits: 0,
};
const stubServer = http.createServer((req, res) => {
  stub.hits++;
  const url = new URL(req.url ?? "/", "http://stub");
  const send = (code: number, body: unknown) => {
    res.writeHead(code, { "content-type": "application/json" });
    res.end(JSON.stringify(body));
  };
  let m: RegExpExecArray | null;
  if (req.method === "POST" && url.pathname === "/v1/watch") {
    let raw = "";
    req.on("data", (c) => (raw += c));
    req.on("end", () => {
      stub.watchCalls.push({ auth: req.headers.authorization, body: JSON.parse(raw) });
      send(200, { ok: true });
    });
    return;
  }
  if (req.method === "GET" && (m = /^\/v1\/assets\/([^/]+)$/.exec(url.pathname))) {
    const id = decodeURIComponent(m[1]!);
    if (stub.failAssets.has(id)) return send(500, { error: "boom" });
    const a = stub.assets.get(id);
    return a ? send(200, a) : send(404, { error: "not_found" });
  }
  if (req.method === "GET" && (m = /^\/v1\/collections\/([^/]+)$/.exec(url.pathname))) {
    stub.statusCalls++;
    const c = decodeURIComponent(m[1]!);
    const synced = stub.synced.has(c);
    return send(200, { collection: c, watched: synced, snapshotSlot: synced ? 10 : null });
  }
  if (req.method === "GET" && (m = /^\/v1\/owners\/([^/]+)\/assets$/.exec(url.pathname))) {
    const owner = decodeURIComponent(m[1]!);
    const col = url.searchParams.get("collection");
    const items = [...stub.assets.values()].filter((a) => a.owner === owner && (!col || a.collection === col));
    return send(200, { items });
  }
  send(404, { error: "not_found" });
});
await new Promise<void>((r) => stubServer.listen(0, "127.0.0.1", r));
const stubPort = (stubServer.address() as AddressInfo).port;

/* ------------------------------------------------------------------ */
/* Environment (must be set before any src/ module is imported)         */
/* ------------------------------------------------------------------ */

Object.assign(process.env, {
  DATABASE_URL: `file:${path.join(tmp, "test.db")}`,
  UPLOAD_DIR: path.join(tmp, "uploads"),
  SESSION_SECRET: "test-session-secret",
  RPC_URL: "http://127.0.0.1:9", // discard port: accidental RPC fails fast
  DAS_RPC_URL: "",
  TREASURY_SECRET: JSON.stringify(Array.from(treasuryKp.secretKey)),
  TREASURY_KEYPAIR_PATH: "",
  INDEXER_URL: `http://127.0.0.1:${stubPort}`,
  INDEXER_API_TOKEN: API_TOKEN,
  INDEXER_WEBHOOK_SECRET: WEBHOOK_SECRET,
  INDEXER_TIMEOUT_MS: "1500",
  ESCROW_PROGRAM_ID: "8M89GNxqsGKevFWS1CfwsGgcq3iQnon28yKzajYRz8UV",
});

execFileSync(path.join(serverRoot, "../node_modules/.bin/prisma"), ["migrate", "deploy"], {
  cwd: serverRoot,
  env: process.env,
  stdio: "pipe",
});

const { buildApp } = await import("../src/app.js");
const { db } = await import("../src/db.js");
const escrow = await import("../src/lib/escrow.js");
const { signWebhookBody } = await import("../src/routes/internal.js");
const { getAssetInfo, listAssetsOwnedBy } = await import("../src/lib/assets.js");
const { markOrderPaidHooks } = await import("../src/lib/fulfillment.js");
const { MPL_CORE_PROGRAM_ID } = await import("../src/env.js");

/* ------------------------------------------------------------------ */
/* Injected chain services                                              */
/* ------------------------------------------------------------------ */

const transfers: Array<{ asset: string; to: string }> = [];
const transferFaults = { failNext: 0, attempts: 0 };
const saleAccounts = new Map<string, import("../src/lib/escrow.js").SaleAccount>();
const txLogs = new Map<string, { err: unknown; logs: string[]; slot: number }>();
const host = Keypair.generate().publicKey.toBase58();

const app = await buildApp({
  logger: false,
  services: {
    async transferFromTreasury(asset, to) {
      transferFaults.attempts++;
      if (transferFaults.failNext > 0) {
        transferFaults.failNext--;
        throw new Error("simulated RPC failure while sending the NFT");
      }
      transfers.push({ asset: asset.id, to });
      const a = stub.assets.get(asset.id);
      if (a) a.owner = to; // the indexer would observe the transfer
      return "TransferSig" + transfers.length;
    },
    async getCollectionInfo(address) {
      return { address, name: "Test Collection", standard: "core", authorities: [host] };
    },
    async verifyPayment() {
      throw new Error("verifyPayment must not be called in this test");
    },
    async fetchSaleAccount(sale) {
      return saleAccounts.get(sale.toBase58()) ?? null;
    },
    async fetchTxLogs(signature) {
      return txLogs.get(signature) ?? null;
    },
  },
});
await app.ready();

/* ------------------------------------------------------------------ */
/* Helpers                                                              */
/* ------------------------------------------------------------------ */

let passed = 0;
let failed = 0;
async function test(name: string, fn: () => Promise<void> | void): Promise<void> {
  try {
    await fn();
    passed++;
    console.log(`  ok   ${name}`);
  } catch (e) {
    failed++;
    console.log(`  FAIL ${name}`);
    console.log(e instanceof Error ? (e.stack ?? e.message).replace(/^/gm, "       ") : e);
  }
}

const token = (wallet: string) => app.jwt.sign({ wallet });
async function api(method: "GET" | "POST" | "PATCH", url: string, wallet?: string, body?: unknown) {
  const res = await app.inject({
    method,
    url,
    headers: wallet ? { authorization: `Bearer ${token(wallet)}` } : {},
    ...(body !== undefined ? { payload: body as object } : {}),
  });
  return { status: res.statusCode, json: res.json() as any };
}

async function webhook(envelope: unknown, opts: { signature?: string; raw?: string } = {}) {
  const raw = opts.raw ?? JSON.stringify(envelope);
  const res = await app.inject({
    method: "POST",
    url: "/internal/chain-events",
    headers: {
      "content-type": "application/json",
      ...(opts.signature !== null ? { "x-timy-signature": opts.signature ?? signWebhookBody(WEBHOOK_SECRET, raw) } : {}),
    },
    payload: raw,
  });
  return { status: res.statusCode, json: res.json() as any };
}

const fakeSig = () => Keypair.generate().publicKey.toBase58() + Keypair.generate().publicKey.toBase58().slice(0, 20);
const newWallet = () => Keypair.generate().publicKey.toBase58();

function addAsset(owner: string, collection: string, name: string): string {
  const id = newWallet();
  stub.assets.set(id, {
    id,
    name,
    image: null,
    owner,
    collection,
    standard: "core",
    compressed: false,
    programmable: false,
    slot: 1,
  });
  return id;
}

async function until(cond: () => boolean, ms = 2000): Promise<void> {
  const end = Date.now() + ms;
  while (!cond()) {
    if (Date.now() > end) throw new Error("condition not met in time");
    await new Promise((r) => setTimeout(r, 10));
  }
}

const eventBody = (over: Record<string, unknown>) => ({
  title: "Chain Party",
  description: "",
  startAt: new Date(Date.now() + 864e5).toISOString(),
  durationMinutes: 60,
  locationName: "A",
  locationAddress: "B",
  ...over,
});

await db.user.create({ data: { wallet: host, displayName: "Host" } });

/* ------------------------------------------------------------------ */
/* 1. Byte-level contract                                               */
/* ------------------------------------------------------------------ */
console.log("escrow encodings");

await test("orderRef: utf8 zero-padded to 32, hex round-trip", () => {
  const id = "cm4q8z1k70000abcd1234efgh"; // cuid-shaped, 25 bytes
  const ref = escrow.encodeOrderRef(id);
  assert.equal(ref.length, 32);
  assert.deepEqual(ref.subarray(0, 25), Buffer.from(id, "utf8"));
  assert.ok(ref.subarray(25).every((b) => b === 0));
  assert.equal(escrow.decodeOrderRef(ref), id);
  const hex = escrow.orderRefToHex(id);
  assert.match(hex, /^[0-9a-f]{64}$/);
  assert.equal(escrow.orderRefFromHex(hex), id);
  const full = "x".repeat(32);
  assert.equal(escrow.decodeOrderRef(escrow.encodeOrderRef(full)), full);
});

await test("orderRef: rejects oversize ids, NULs and non-canonical padding", () => {
  assert.throws(() => escrow.encodeOrderRef("x".repeat(33)), RangeError);
  assert.throws(() => escrow.encodeOrderRef(""), RangeError);
  assert.throws(() => escrow.encodeOrderRef("a\0b"), RangeError);
  const bad = escrow.encodeOrderRef("abc");
  bad[10] = 7;
  assert.throws(() => escrow.decodeOrderRef(bad), RangeError);
  assert.throws(() => escrow.decodeOrderRef(Buffer.alloc(32)), RangeError);
  assert.throws(() => escrow.decodeOrderRef(Buffer.alloc(31)), RangeError);
});

await test("PDA derivation matches solana-cli vectors and the contract's seeds", () => {
  // Vectors computed independently with the Rust CLI (host = CoRE… as a fixed key):
  //   solana find-program-derived-address 8M89… string:sale pubkey:CoRE… hex:<sha256(id)>
  //   solana find-program-derived-address 8M89… string:receipt pubkey:<sale> pubkey:CoRE…
  const id = "cm4timyknownvector0000001";
  const vectorHost = new PublicKey(MPL_CORE_PROGRAM_ID);
  assert.equal(escrow.eventIdHex(id), createHash("sha256").update(id, "utf8").digest("hex"));
  assert.equal(escrow.eventIdHex(id), "fed27f18a0a89a0add10ada1305ea71d9d0753e5aa9574ba034bf63ad3a3a610");
  const [sale] = escrow.deriveSalePda(vectorHost, id);
  assert.equal(sale.toBase58(), "FmnjsHzVxGaAKqxT8NxMPCLaP9S7ayp87Ebs8EHEiFFm");
  const [manual] = PublicKey.findProgramAddressSync(
    [Buffer.from("sale"), vectorHost.toBuffer(), createHash("sha256").update(id).digest()],
    new PublicKey("8M89GNxqsGKevFWS1CfwsGgcq3iQnon28yKzajYRz8UV"),
  );
  assert.ok(manual.equals(sale));
  // A different host gets a different Sale: nobody can squat another host's PDA.
  assert.ok(!escrow.deriveSalePda(Keypair.generate().publicKey, id)[0].equals(sale));
  const [receipt] = escrow.deriveReceiptPda(sale, vectorHost);
  assert.equal(receipt.toBase58(), "ErpFpGdr8ixxcVptFodgBxznPAPDqUw7jBs2YYHefku3");
});

await test("buy ix data = disc ‖ order_ref ‖ max_price_lamports (u64 LE)", () => {
  const k = () => Keypair.generate().publicKey;
  const ix = escrow.buildBuyInstruction({
    buyer: k(), sale: k(), payout: k(), collection: k(), asset: k(),
    orderId: "order1", maxPriceLamports: 0x0102030405060708n,
  });
  assert.equal(ix.data.length, 48);
  assert.deepEqual(ix.data.subarray(0, 8), escrow.BUY_IX_DISCRIMINATOR);
  assert.deepEqual(ix.data.subarray(8, 40), escrow.encodeOrderRef("order1"));
  assert.deepEqual([...ix.data.subarray(40)], [8, 7, 6, 5, 4, 3, 2, 1]);
  assert.throws(() =>
    escrow.buildBuyInstruction({
      buyer: k(), sale: k(), payout: k(), collection: k(), asset: k(), orderId: "o", maxPriceLamports: 1n << 64n,
    }),
  );
});

await test("Anchor discriminators = sha256(namespace:name)[..8]", () => {
  const d = (s: string) => createHash("sha256").update(s).digest().subarray(0, 8);
  assert.deepEqual(escrow.SALE_ACCOUNT_DISCRIMINATOR, d("account:Sale"));
  assert.deepEqual(escrow.TICKET_PURCHASED_DISCRIMINATOR, d("event:TicketPurchased"));
  assert.deepEqual(escrow.BUY_IX_DISCRIMINATOR, d("global:buy"));
});

await test("Sale account borsh layout decodes field-by-field", () => {
  const [h, p, c] = [newWallet(), newWallet(), newWallet()];
  const eid = escrow.eventIdBytes("evt");
  const tail = Buffer.alloc(8 + 2 + 4 * 3 + 1 + 1);
  tail.writeBigUInt64LE(123_456_789n, 0);
  tail.writeUInt16LE(3, 8);
  tail.writeUInt32LE(10, 10);
  tail.writeUInt32LE(4, 14);
  tail.writeUInt32LE(1, 18);
  tail.writeUInt8(1, 22);
  tail.writeUInt8(251, 23);
  const buf = Buffer.concat([
    escrow.SALE_ACCOUNT_DISCRIMINATOR,
    new PublicKey(h).toBuffer(),
    new PublicKey(p).toBuffer(),
    new PublicKey(c).toBuffer(),
    eid,
    tail,
  ]);
  assert.equal(buf.length, 8 + 32 * 4 + 8 + 2 + 12 + 2);
  assert.deepEqual(escrow.decodeSaleAccount(buf), {
    host: h,
    payout: p,
    collection: c,
    eventIdHex: eid.toString("hex"),
    priceLamports: 123_456_789n,
    maxPerWallet: 3,
    listed: 10,
    sold: 4,
    withdrawn: 1,
    paused: true,
    bump: 251,
  });
  assert.throws(() => escrow.decodeSaleAccount(Buffer.concat([Buffer.alloc(8), buf.subarray(8)])));
});

/* ------------------------------------------------------------------ */
/* 2. Indexer-backed reads                                              */
/* ------------------------------------------------------------------ */
console.log("indexer client");

await test("getAssetInfo reads from the indexer and falls back on error", async () => {
  const col = newWallet();
  const id = addAsset(host, col, "Indexed");
  const info = await getAssetInfo(id);
  assert.equal(info?.owner, host);
  assert.equal(info?.collection, col);
  stub.failAssets.add(id);
  const before = stub.hits;
  // indexer 500 → RPC fallback (unreachable in this test) → null, never a throw
  assert.equal(await getAssetInfo(id), null);
  assert.ok(stub.hits > before);
  stub.failAssets.delete(id);
});

await test("owner listings use the indexer only for synced collections", async () => {
  const col = newWallet();
  const owner = newWallet();
  addAsset(owner, col, "Unsynced");
  // Not watched/snapshotted: an (empty or partial) indexer answer is not
  // trusted, the chain is asked instead (unreachable here → error, not []).
  await assert.rejects(listAssetsOwnedBy(owner, col));
  stub.synced.add(col);
  const items = await listAssetsOwnedBy(owner, col);
  assert.equal(items.length, 1);
  const calls = stub.statusCalls;
  assert.equal((await listAssetsOwnedBy(owner, col)).length, 1);
  assert.equal(stub.statusCalls, calls, "synced status is cached");
  // Token-Metadata collections are never indexed → never synced → RPC/DAS.
  const tm = newWallet();
  addAsset(owner, tm, "TM-like");
  await assert.rejects(listAssetsOwnedBy(owner, tm));
});

/* ------------------------------------------------------------------ */
/* 3. Webhook authentication                                            */
/* ------------------------------------------------------------------ */
console.log("webhook auth");

const sampleEnvelope = {
  id: "sig:0",
  kind: "deposit",
  slot: 1,
  signature: "sig",
  commitment: "confirmed",
  blockTime: 1700000000,
  data: { sale: newWallet(), asset: newWallet() },
};

await test("missing signature header → 401", async () => {
  const r = await webhook(sampleEnvelope, { signature: null as unknown as string });
  assert.equal(r.status, 401);
});

await test("bad HMAC → 401 (and nothing recorded)", async () => {
  const r = await webhook(sampleEnvelope, { signature: signWebhookBody("wrong-secret", JSON.stringify(sampleEnvelope)) });
  assert.equal(r.status, 401);
  const r2 = await webhook(sampleEnvelope, { signature: "zz" });
  assert.equal(r2.status, 401);
  assert.equal(await db.processedChainEvent.count(), 0);
});

await test("HMAC covers raw bytes: re-serialised body with same JSON value → 401", async () => {
  const raw = JSON.stringify(sampleEnvelope);
  const sig = signWebhookBody(WEBHOOK_SECRET, raw);
  const r = await webhook(null, { raw: JSON.stringify(sampleEnvelope, null, 2), signature: sig });
  assert.equal(r.status, 401);
});

await test("valid HMAC + malformed envelope → 400", async () => {
  const r = await webhook({ id: "x", kind: "nope" });
  assert.equal(r.status, 400);
  assert.equal(r.json.error, "bad_payload");
});

await test("valid deposit event → 200 recorded; redelivery → 200 duplicate", async () => {
  const r = await webhook(sampleEnvelope);
  assert.equal(r.status, 200);
  assert.equal(r.json.outcome, "recorded");
  const r2 = await webhook(sampleEnvelope);
  assert.equal(r2.status, 200);
  assert.equal(r2.json.duplicate, true);
});

/* ------------------------------------------------------------------ */
/* 4. Treasury mode: memo payment via webhook                           */
/* ------------------------------------------------------------------ */
console.log("treasury payment webhook");

const treasury = treasuryKp.publicKey.toBase58();
const tCollection = newWallet();
const tPayout = newWallet();
const tAssets = [addAsset(treasury, tCollection, "T#1"), addAsset(treasury, tCollection, "T#2")];
stub.synced.add(tCollection);
const buyerA = newWallet();
const buyerB = newWallet();
await db.user.createMany({ data: [{ wallet: buyerA }, { wallet: buyerB }] });
let tEventId = "";
let tOrderId = "";
const paySig = fakeSig();

await test("treasury event create registers payout + collection with /v1/watch", async () => {
  stub.watchCalls.length = 0;
  const r = await api("POST", "/events", host, eventBody({ priceLamports: 5000, collectionAddress: tCollection, payoutWallet: tPayout }));
  assert.equal(r.status, 200, JSON.stringify(r.json));
  tEventId = r.json.event.id;
  assert.equal(r.json.event.sellMode, "treasury");
  assert.equal(r.json.escrow, null);
  await until(() => stub.watchCalls.length > 0);
  assert.equal(stub.watchCalls[0]!.auth, `Bearer ${API_TOKEN}`);
  assert.deepEqual(stub.watchCalls[0]!.body, { addresses: [tPayout], collections: [tCollection] });
});

await test("sellMode host_signed is refused with a rename hint", async () => {
  const r = await api("POST", "/events", host, eventBody({ sellMode: "host_signed", collectionAddress: tCollection }));
  assert.equal(r.status, 400);
  assert.equal(r.json.error, "sell_mode_renamed");
});

await test("order creation reserves an asset from indexer inventory", async () => {
  const r = await api("POST", `/events/${tEventId}/orders`, buyerA);
  assert.equal(r.status, 201, JSON.stringify(r.json));
  tOrderId = r.json.order.id;
  assert.ok(tAssets.includes(r.json.order.nftMint));
  assert.deepEqual(r.json.payment, { payTo: tPayout, lamports: 5000, memo: tOrderId });
});

const payment = (over: Record<string, unknown> = {}, sig = paySig) => ({
  id: `${sig}:1`,
  kind: "payment",
  slot: 100,
  signature: sig,
  commitment: "confirmed",
  blockTime: 1700000000,
  data: { orderId: tOrderId, payer: buyerA, payTo: tPayout, lamports: "5000", ...over },
});

await test("payment with wrong payer / payee / amount → 200 ignored, order untouched", async () => {
  for (const [over, reason] of [
    [{ payer: buyerB }, "wrong_payer"],
    [{ payTo: newWallet() }, "wrong_payee"],
    [{ lamports: "4999" }, "underpaid"],
  ] as const) {
    const sig = fakeSig();
    const r = await webhook(payment(over, sig));
    assert.equal(r.status, 200);
    assert.equal(r.json.outcome, `ignored:${reason}`);
  }
  const o = await db.order.findUniqueOrThrow({ where: { id: tOrderId } });
  assert.equal(o.status, "pending");
  assert.equal(transfers.length, 0);
});

await test("valid payment webhook → order paid → fulfilled via treasury transfer + ticket", async () => {
  const r = await webhook(payment());
  assert.equal(r.status, 200, JSON.stringify(r.json));
  assert.equal(r.json.outcome, "applied");
  const o = await db.order.findUniqueOrThrow({ where: { id: tOrderId } });
  assert.equal(o.status, "fulfilled");
  assert.equal(o.paymentSig, paySig);
  assert.equal(o.transferSig, "TransferSig1");
  assert.equal(transfers.length, 1);
  assert.deepEqual(transfers[0], { asset: o.nftMint, to: buyerA });
  const tickets = await db.ticket.findMany({ where: { eventId: tEventId } });
  assert.equal(tickets.length, 1);
  assert.equal(tickets[0]!.wallet, buyerA);
});

await test("duplicate payment delivery → 2xx, no second transfer, no second ticket", async () => {
  const r = await webhook(payment());
  assert.equal(r.status, 200);
  assert.equal(r.json.duplicate, true);
  // Same tx reported under a different ix id still cannot double-deliver.
  const r2 = await webhook({ ...payment(), id: `${paySig}:2` });
  assert.equal(r2.status, 200);
  assert.equal(transfers.length, 1);
  assert.equal(await db.ticket.count({ where: { eventId: tEventId } }), 1);
});

await test("second payment for an already-paid order → ignored (manual refund), no delivery", async () => {
  const r = await webhook(payment({}, fakeSig()));
  assert.equal(r.status, 200);
  assert.equal(r.json.outcome, "ignored:order_already_paid");
  assert.equal(transfers.length, 1);
});

await test("/orders/:id/confirm after webhook fulfilment is a no-op", async () => {
  const r = await api("POST", `/orders/${tOrderId}/confirm`, buyerA, { signature: paySig });
  assert.equal(r.status, 200);
  assert.equal(r.json.order.status, "fulfilled");
});

await test("reverted payment after delivery → order flagged, ticket kept", async () => {
  const r = await webhook({
    id: `revert-${paySig}`,
    kind: "reverted",
    slot: 400,
    signature: paySig,
    commitment: "confirmed",
    blockTime: null,
    data: { originalId: `${paySig}:1` },
  });
  assert.equal(r.status, 200, JSON.stringify(r.json));
  const o = await db.order.findUniqueOrThrow({ where: { id: tOrderId } });
  assert.equal(o.status, "fulfilled");
  assert.equal(o.failReason, `chain_reverted:${paySig}:1`);
  assert.equal(await db.ticket.count({ where: { eventId: tEventId } }), 1);
  const mark = await db.processedChainEvent.findUniqueOrThrow({ where: { id: `${paySig}:1` } });
  assert.ok(mark.revertedAt);
});

const tPayment = (orderId: string, payer: string, sig = fakeSig()) => ({
  id: `${sig}:1`,
  kind: "payment",
  slot: 100,
  signature: sig,
  commitment: "confirmed",
  blockTime: 1700000000,
  data: { orderId, payer, payTo: tPayout, lamports: "5000" },
});
async function newTreasuryOrder(): Promise<{ buyer: string; orderId: string }> {
  addAsset(treasury, tCollection, `T#${tAssets.length + 1}`);
  tAssets.push("x");
  const buyer = newWallet();
  await db.user.create({ data: { wallet: buyer } });
  const r = await api("POST", `/events/${tEventId}/orders`, buyer);
  assert.equal(r.status, 201, JSON.stringify(r.json));
  return { buyer, orderId: r.json.order.id };
}

await test("concurrent duplicate deliveries → exactly one applies, one transfer, one record", async () => {
  const { buyer, orderId } = await newTreasuryOrder();
  const env = tPayment(orderId, buyer);
  const before = transfers.length;
  const [r1, r2] = await Promise.all([webhook(env), webhook(env)]);
  assert.equal(r1.status, 200, JSON.stringify(r1.json));
  assert.equal(r2.status, 200, JSON.stringify(r2.json));
  assert.equal([r1, r2].filter((r) => r.json.duplicate === false).length, 1);
  assert.equal(transfers.length, before + 1);
  assert.equal(await db.processedChainEvent.count({ where: { id: env.id } }), 1);
  assert.equal(await db.ticket.count({ where: { eventId: tEventId, wallet: buyer } }), 1);
  assert.equal((await db.order.findUniqueOrThrow({ where: { id: orderId } })).status, "fulfilled");
});

await test("transient transfer failure → 5xx, nothing recorded; redelivery applies once", async () => {
  const { buyer, orderId } = await newTreasuryOrder();
  const env = tPayment(orderId, buyer);
  const before = transfers.length;
  transferFaults.failNext = 1;
  const r1 = await webhook(env);
  assert.equal(r1.status, 502, JSON.stringify(r1.json));
  assert.equal(await db.processedChainEvent.count({ where: { id: env.id } }), 0);
  assert.equal((await db.order.findUniqueOrThrow({ where: { id: orderId } })).status, "paid");
  const r2 = await webhook(env);
  assert.equal(r2.status, 200, JSON.stringify(r2.json));
  assert.equal(r2.json.outcome, "applied");
  assert.equal((await db.order.findUniqueOrThrow({ where: { id: orderId } })).status, "fulfilled");
  assert.equal(transfers.length, before + 1, "exactly one successful transfer");
});

await test("reservation expiring between read and write of markOrderPaid → order revived, not lost", async () => {
  const { buyer, orderId } = await newTreasuryOrder();
  markOrderPaidHooks.beforeUpdate = async (id, attempt) => {
    // What a concurrent getInventory → expireStaleOrders does at the TTL.
    if (id === orderId && attempt === 1) {
      await db.order.update({
        where: { id },
        data: { status: "failed", failReason: "reservation_expired", closedAt: new Date() },
      });
    }
  };
  try {
    const r = await webhook(tPayment(orderId, buyer));
    assert.equal(r.status, 200, JSON.stringify(r.json));
    assert.equal(r.json.outcome, "applied");
  } finally {
    markOrderPaidHooks.beforeUpdate = null;
  }
  const o = await db.order.findUniqueOrThrow({ where: { id: orderId } });
  assert.equal(o.status, "fulfilled");
  assert.equal(await db.ticket.count({ where: { eventId: tEventId, wallet: buyer } }), 1);
});

await test("reverted arriving before its original → tombstone; the original is then never applied", async () => {
  const { buyer, orderId } = await newTreasuryOrder();
  const env = tPayment(orderId, buyer);
  const before = transfers.length;
  const rv = await webhook({
    id: `${env.id}:reverted`,
    kind: "reverted",
    slot: 100,
    signature: env.signature,
    commitment: "finalized",
    blockTime: null,
    data: { originalId: env.id },
  });
  assert.equal(rv.status, 200, JSON.stringify(rv.json));
  assert.equal(rv.json.outcome, "ignored:unknown_original");
  const late = await webhook(env);
  assert.equal(late.status, 200);
  assert.equal(late.json.duplicate, true);
  assert.equal(late.json.outcome, "ignored:reverted_before_delivery");
  assert.equal((await db.order.findUniqueOrThrow({ where: { id: orderId } })).status, "pending");
  assert.equal(transfers.length, before, "no NFT for a reverted payment");
});

/* ------------------------------------------------------------------ */
/* 5. Escrow mode                                                       */
/* ------------------------------------------------------------------ */
console.log("escrow mode");

const eCollection = newWallet();
stub.synced.add(eCollection);
const treasuryTransfersBeforeEscrow = transfers.length;
const ePayout = newWallet();
let eEventId = "";
let eSale = "";
const eAssets: string[] = [];
const buyerC = newWallet();
const buyerD = newWallet();
await db.user.createMany({ data: [{ wallet: buyerC }, { wallet: buyerD }] });
const escrowOrders = new Map<string, any>();

await test("escrow event create derives Sale PDA from host + Event.id and watches it", async () => {
  stub.watchCalls.length = 0;
  const r = await api(
    "POST",
    "/events",
    host,
    eventBody({ sellMode: "escrow", priceLamports: 7000, collectionAddress: eCollection, payoutWallet: ePayout }),
  );
  assert.equal(r.status, 200, JSON.stringify(r.json));
  eEventId = r.json.event.id;
  eSale = r.json.event.escrowSale;
  assert.equal(eSale, escrow.deriveSalePda(new PublicKey(host), eEventId)[0].toBase58());
  assert.deepEqual(r.json.escrow, {
    programId: "8M89GNxqsGKevFWS1CfwsGgcq3iQnon28yKzajYRz8UV",
    sale: eSale,
    eventIdHex: escrow.eventIdHex(eEventId),
    payout: ePayout,
    collection: eCollection,
    priceLamports: 7000,
  });
  await until(() => stub.watchCalls.length > 0);
  assert.deepEqual(stub.watchCalls[0]!.body, { addresses: [ePayout, eSale], collections: [eCollection] });
});

await test("escrow payout is immutable on PATCH", async () => {
  const r = await api("PATCH", `/events/${eEventId}`, host, { payoutWallet: newWallet() });
  assert.equal(r.status, 400);
  assert.equal(r.json.error, "payout_immutable");
});

await test("order before create_sale → 409 sale_not_initialized", async () => {
  const r = await api("POST", `/events/${eEventId}/orders`, buyerC);
  assert.equal(r.status, 409);
  assert.equal(r.json.error, "sale_not_initialized");
});

await test("concurrent escrow buyers get different reserved assets + buy ix", async () => {
  saleAccounts.set(eSale, {
    host,
    payout: ePayout,
    collection: eCollection,
    eventIdHex: escrow.eventIdHex(eEventId),
    priceLamports: 7000n,
    maxPerWallet: 0,
    listed: 2,
    sold: 0,
    withdrawn: 0,
    paused: false,
    bump: 255,
  });
  eAssets.push(addAsset(eSale, eCollection, "E#1"), addAsset(eSale, eCollection, "E#2"));
  const [rc, rd] = await Promise.all([
    api("POST", `/events/${eEventId}/orders`, buyerC),
    api("POST", `/events/${eEventId}/orders`, buyerD),
  ]);
  assert.equal(rc.status, 201, JSON.stringify(rc.json));
  assert.equal(rd.status, 201, JSON.stringify(rd.json));
  assert.notEqual(rc.json.escrow.asset, rd.json.escrow.asset);
  for (const [buyer, r] of [
    [buyerC, rc],
    [buyerD, rd],
  ] as const) {
    escrowOrders.set(buyer, r.json);
    const e = r.json.escrow;
    assert.equal(r.json.payment, null);
    assert.equal(e.mode, "escrow");
    assert.equal(e.programId, "8M89GNxqsGKevFWS1CfwsGgcq3iQnon28yKzajYRz8UV");
    assert.equal(e.sale, eSale);
    assert.ok(eAssets.includes(e.asset));
    assert.equal(e.asset, r.json.order.nftMint);
    assert.equal(e.priceLamports, 7000);
    assert.equal(e.maxPriceLamports, "7000");
    assert.equal(escrow.orderRefFromHex(e.orderRef), r.json.order.id);
    assert.equal(e.receipt, escrow.deriveReceiptPda(new PublicKey(eSale), new PublicKey(buyer))[0].toBase58());
    const data = Buffer.from(e.instruction.data, "base64");
    const max = Buffer.alloc(8);
    max.writeBigUInt64LE(7000n);
    assert.deepEqual(data, Buffer.concat([escrow.BUY_IX_DISCRIMINATOR, escrow.encodeOrderRef(r.json.order.id), max]));
    assert.deepEqual(
      e.instruction.keys.map((k: any) => k.pubkey),
      [buyer, eSale, ePayout, eCollection, e.asset, e.receipt, MPL_CORE_PROGRAM_ID, "11111111111111111111111111111111"],
    );
  }
  const late = newWallet();
  await db.user.create({ data: { wallet: late } });
  const third = await api("POST", `/events/${eEventId}/orders`, late);
  assert.equal(third.status, 409);
  assert.equal(third.json.error, "sold_out");
});

const purchase = (buyer: string, sig: string) => {
  const o = escrowOrders.get(buyer);
  return {
    id: `${sig}:0`,
    kind: "escrow_purchase",
    slot: 200,
    signature: sig,
    commitment: "confirmed",
    blockTime: 1700000001,
    data: {
      orderId: o.order.id,
      sale: eSale,
      eventIdHex: escrow.eventIdHex(eEventId),
      asset: o.escrow.asset,
      buyer,
      payout: ePayout,
      priceLamports: "7000",
    },
  };
};
const buySigC = fakeSig();

await test("escrow_purchase webhook → order fulfilled + ticket upserted", async () => {
  const r = await webhook(purchase(buyerC, buySigC));
  assert.equal(r.status, 200, JSON.stringify(r.json));
  assert.equal(r.json.outcome, "applied");
  const o = await db.order.findUniqueOrThrow({ where: { id: escrowOrders.get(buyerC).order.id } });
  assert.equal(o.status, "fulfilled");
  assert.equal(o.paymentSig, buySigC);
  assert.equal(o.transferSig, buySigC);
  const t = await db.ticket.findUniqueOrThrow({ where: { nftMint: o.nftMint! } });
  assert.equal(t.wallet, buyerC);
  assert.equal(t.eventId, eEventId);
  assert.equal(transfers.length, treasuryTransfersBeforeEscrow, "escrow mode must never use the treasury");
});

await test("duplicate escrow_purchase → 2xx and no double ticket", async () => {
  const r = await webhook(purchase(buyerC, buySigC));
  assert.equal(r.status, 200);
  assert.equal(r.json.duplicate, true);
  assert.equal(await db.ticket.count({ where: { eventId: eEventId } }), 1);
});

await test("escrow_purchase for unknown sale / wrong event id → 200 ignored", async () => {
  const p = purchase(buyerC, fakeSig());
  const r = await webhook({ ...p, data: { ...p.data, sale: newWallet() } });
  assert.equal(r.json.outcome, "ignored:unknown_sale");
  const p2 = purchase(buyerC, fakeSig());
  const r2 = await webhook({ ...p2, data: { ...p2.data, eventIdHex: "00".repeat(32) } });
  assert.equal(r2.json.outcome, "ignored:event_id_mismatch");
  assert.equal(await db.ticket.count({ where: { eventId: eEventId } }), 1);
});

const buySigD = fakeSig();
function buyLogs(buyer: string, orderId: string, asset: string): string[] {
  const data = escrow.encodeTicketPurchased({
    sale: eSale,
    eventIdHex: escrow.eventIdHex(eEventId),
    asset,
    buyer,
    payout: ePayout,
    priceLamports: 7000n,
    orderRefHex: escrow.orderRefToHex(orderId),
    sold: 2,
  });
  const pid = escrow.escrowProgramId.toBase58();
  // Decoy: identical bytes logged from inside the mpl-core CPI must be ignored.
  const decoy = escrow.encodeTicketPurchased({
    sale: eSale,
    eventIdHex: escrow.eventIdHex(eEventId),
    asset: newWallet(),
    buyer,
    payout: ePayout,
    priceLamports: 1n,
    orderRefHex: escrow.orderRefToHex(orderId),
    sold: 99,
  });
  return [
    `Program ${pid} invoke [1]`,
    "Program log: Instruction: Buy",
    "Program 11111111111111111111111111111111 invoke [2]",
    "Program 11111111111111111111111111111111 success",
    `Program ${MPL_CORE_PROGRAM_ID} invoke [2]`,
    `Program data: ${decoy.toString("base64")}`,
    `Program ${MPL_CORE_PROGRAM_ID} success`,
    `Program data: ${data.toString("base64")}`,
    `Program ${pid} consumed 41234 of 200000 compute units`,
    `Program ${pid} success`,
  ];
}

await test("TicketPurchased log decoding tracks the invoke stack", () => {
  const o = escrowOrders.get(buyerD);
  const evs = escrow.ticketPurchasedFromLogs(buyLogs(buyerD, o.order.id, o.escrow.asset));
  assert.equal(evs.length, 1);
  assert.equal(evs[0]!.asset, o.escrow.asset);
  assert.equal(evs[0]!.orderId, o.order.id);
  assert.equal(evs[0]!.priceLamports, 7000n);
  assert.equal(evs[0]!.sold, 2);
});

await test("log decoding: a CPI callee printing `success` does not unwind the escrow frame", () => {
  const o = escrowOrders.get(buyerD);
  const logs = buyLogs(buyerD, o.order.id, o.escrow.asset);
  // mpl-core frame logs "Program log: success" before the decoy `Program data:`;
  // popping on that line would attribute the decoy to the escrow program.
  const i = logs.findIndex((l) => l.startsWith(`Program ${MPL_CORE_PROGRAM_ID} invoke`));
  logs.splice(i + 1, 0, "Program log: success");
  const evs = escrow.ticketPurchasedFromLogs(logs);
  assert.equal(evs.length, 1);
  assert.equal(evs[0]!.sold, 2);
});

await test("/confirm escrow fallback: tx without matching TicketPurchased → 400", async () => {
  const o = escrowOrders.get(buyerD);
  const sig = fakeSig();
  txLogs.set(sig, { err: null, slot: 300, logs: buyLogs(buyerD, "someOtherOrderId", o.escrow.asset) });
  const r = await api("POST", `/orders/${o.order.id}/confirm`, buyerD, { signature: sig });
  assert.equal(r.status, 400);
  assert.equal(r.json.error, "purchase_mismatch");
  const failedSig = fakeSig();
  txLogs.set(failedSig, { err: { InstructionError: [0, { Custom: 6000 }] }, slot: 300, logs: [] });
  const r2 = await api("POST", `/orders/${o.order.id}/confirm`, buyerD, { signature: failedSig });
  assert.equal(r2.json.error, "purchase_failed");
});

await test("/confirm escrow fallback: decodes TicketPurchased → fulfilled + ticket", async () => {
  const o = escrowOrders.get(buyerD);
  txLogs.set(buySigD, { err: null, slot: 301, logs: buyLogs(buyerD, o.order.id, o.escrow.asset) });
  const r = await api("POST", `/orders/${o.order.id}/confirm`, buyerD, { signature: buySigD });
  assert.equal(r.status, 200, JSON.stringify(r.json));
  assert.equal(r.json.order.status, "fulfilled");
  assert.equal(r.json.order.paymentSig, buySigD);
  assert.equal((await db.ticket.findUniqueOrThrow({ where: { nftMint: o.escrow.asset } })).wallet, buyerD);
});

await test("webhook arriving after /confirm for the same buy → applied idempotently", async () => {
  const r = await webhook(purchase(buyerD, buySigD));
  assert.equal(r.status, 200);
  assert.equal(r.json.outcome, "applied");
  assert.equal(await db.ticket.count({ where: { eventId: eEventId } }), 2);
});

await test("direct on-chain buy without an order still yields a ticket", async () => {
  const stranger = newWallet();
  const asset = addAsset(eSale, eCollection, "E#3");
  const sig = fakeSig();
  const r = await webhook({
    ...purchase(buyerC, sig),
    data: { ...purchase(buyerC, sig).data, orderId: "notAnOrder", asset, buyer: stranger },
  });
  assert.equal(r.status, 200);
  assert.equal(r.json.outcome, "ignored:no_matching_order");
  assert.equal((await db.ticket.findUniqueOrThrow({ where: { nftMint: asset } })).wallet, stranger);
});

await test("reverted escrow_purchase → order flagged, ticket not deleted", async () => {
  const r = await webhook({
    id: `revert-${buySigC}`,
    kind: "reverted",
    slot: 500,
    signature: buySigC,
    commitment: "confirmed",
    blockTime: null,
    data: { originalId: `${buySigC}:0` },
  });
  assert.equal(r.status, 200);
  const o = await db.order.findUniqueOrThrow({ where: { id: escrowOrders.get(buyerC).order.id } });
  assert.equal(o.failReason, `chain_reverted:${buySigC}:0`);
  assert.ok(await db.ticket.findUnique({ where: { nftMint: o.nftMint! } }));
});

await test("Sale with a different host or payout than the event → 409 sale_mismatch", async () => {
  const acc = saleAccounts.get(eSale)!;
  for (const over of [{ host: newWallet() }, { payout: newWallet() }]) {
    saleAccounts.set(eSale, { ...acc, ...over });
    const r = await api("POST", `/events/${eEventId}/orders`, buyerC);
    assert.equal(r.status, 409);
    assert.equal(r.json.error, "sale_mismatch");
  }
  saleAccounts.set(eSale, acc);
});

await test("PATCH price on an escrow event must match the on-chain Sale price", async () => {
  const r = await api("PATCH", `/events/${eEventId}`, host, { priceLamports: 9000 });
  assert.equal(r.status, 409);
  assert.equal(r.json.error, "price_not_on_chain");
  const acc = saleAccounts.get(eSale)!;
  saleAccounts.set(eSale, { ...acc, priceLamports: 9000n }); // host sent update_sale
  const ok = await api("PATCH", `/events/${eEventId}`, host, { priceLamports: 9000 });
  assert.equal(ok.status, 200, JSON.stringify(ok.json));
  assert.equal(ok.json.escrow.priceLamports, 9000);
  saleAccounts.set(eSale, acc);
  assert.equal((await api("PATCH", `/events/${eEventId}`, host, { priceLamports: 7000 })).status, 200);
});

await test("failed buy: retry reuses the pending order (re-reserving a sold asset); cancel frees the allowance", async () => {
  const acc = saleAccounts.get(eSale)!;
  saleAccounts.set(eSale, { ...acc, maxPerWallet: 1 });
  const [a4, a5] = [addAsset(eSale, eCollection, "E#4"), addAsset(eSale, eCollection, "E#5")];
  const buyer = newWallet();
  await db.user.create({ data: { wallet: buyer } });
  try {
    const first = await api("POST", `/events/${eEventId}/orders`, buyer);
    assert.equal(first.status, 201, JSON.stringify(first.json));
    const orderId = first.json.order.id;
    // Buy tx failed (e.g. wallet rejected): retrying is not "wallet_limit_reached".
    const again = await api("POST", `/events/${eEventId}/orders`, buyer);
    assert.equal(again.status, 201, JSON.stringify(again.json));
    assert.equal(again.json.order.id, orderId);
    assert.equal(again.json.escrow.asset, first.json.escrow.asset);
    // Buy failed with AssetAlreadySold: its asset is gone → a fresh one is reserved.
    const gone = first.json.escrow.asset;
    stub.assets.get(gone)!.owner = newWallet();
    const third = await api("POST", `/events/${eEventId}/orders`, buyer);
    assert.equal(third.status, 201, JSON.stringify(third.json));
    assert.equal(third.json.order.id, orderId);
    assert.notEqual(third.json.escrow.asset, gone);
    assert.ok([a4, a5].includes(third.json.escrow.asset));

    assert.equal((await api("POST", `/orders/${orderId}/cancel`, newWallet())).status, 403);
    const c = await api("POST", `/orders/${orderId}/cancel`, buyer);
    assert.equal(c.status, 200, JSON.stringify(c.json));
    assert.deepEqual([c.json.order.status, c.json.order.failReason], ["failed", "cancelled"]);
    assert.equal((await api("POST", `/orders/${orderId}/cancel`, buyer)).status, 200, "idempotent");
    const fresh = await api("POST", `/events/${eEventId}/orders`, buyer);
    assert.equal(fresh.status, 201, JSON.stringify(fresh.json));
    assert.notEqual(fresh.json.order.id, orderId);
    // Limit still enforced against a *different*, non-pending holding.
    await db.order.update({ where: { id: fresh.json.order.id }, data: { status: "fulfilled" } });
    const over = await api("POST", `/events/${eEventId}/orders`, buyer);
    assert.equal(over.status, 409);
    assert.equal(over.json.error, "wallet_limit_reached");
    const closed = await api("POST", `/orders/${fresh.json.order.id}/cancel`, buyer);
    assert.equal(closed.status, 409);
    assert.equal(closed.json.error, "not_cancellable");
    const tOrder = await api("POST", `/orders/${tOrderId}/cancel`, buyerA);
    assert.equal(tOrder.status, 409, "treasury orders are not cancellable");
  } finally {
    saleAccounts.set(eSale, acc);
  }
});

/* ------------------------------------------------------------------ */

await app.close();
await db.$disconnect();
stubServer.close();
fs.rmSync(tmp, { recursive: true, force: true });
console.log(`\n${passed} passed, ${failed} failed`);
process.exit(failed === 0 ? 0 : 1);
