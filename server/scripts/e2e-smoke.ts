/**
 * End-to-end smoke test against a RUNNING server (npm run dev -w server) and
 * the seeded demo collection (npm run seed:collection). Exercises the real
 * flows on Devnet: SIWS auth, event creation with collection verification,
 * token gating, a free-ticket order that performs an actual NFT transfer,
 * and every check-in result state. Optionally tests the paid flow if the
 * devnet faucet grants the buyer wallet some SOL.
 */
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import {
  Connection,
  Keypair,
  LAMPORTS_PER_SOL,
  PublicKey,
  SystemProgram,
  Transaction,
  TransactionInstruction,
  sendAndConfirmTransaction,
} from "@solana/web3.js";
import nacl from "tweetnacl";
import bs58 from "bs58";

const API = process.env.API_URL ?? "http://localhost:8787";
const RPC_URL = process.env.RPC_URL?.trim() || "https://api.devnet.solana.com";
const MEMO_PROGRAM = new PublicKey("MemoSq4gqABAXKb96qnH8TysNcWxMyWCqXgDLGmfcHr");
const serverRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

let passed = 0;
function check(cond: unknown, label: string): void {
  if (cond) {
    passed++;
    console.log(`  ✓ ${label}`);
  } else {
    console.error(`  ✗ FAIL: ${label}`);
    process.exit(1);
  }
}

function loadOrCreateKeypair(file: string): Keypair {
  const dir = path.join(serverRoot, ".keys");
  const p = path.join(dir, file);
  if (fs.existsSync(p)) {
    return Keypair.fromSecretKey(Uint8Array.from(JSON.parse(fs.readFileSync(p, "utf8"))));
  }
  const kp = Keypair.generate();
  fs.mkdirSync(dir, { recursive: true });
  fs.writeFileSync(p, JSON.stringify([...kp.secretKey]));
  return kp;
}

/* eslint-disable @typescript-eslint/no-explicit-any */
async function api(
  method: string,
  route: string,
  body?: unknown,
  token?: string,
): Promise<{ status: number; json: any }> {
  const res = await fetch(`${API}${route}`, {
    method,
    headers: {
      "content-type": "application/json",
      ...(token ? { authorization: `Bearer ${token}` } : {}),
    },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  return { status: res.status, json: await res.json().catch(() => null) };
}

async function siws(kp: Keypair): Promise<string> {
  const wallet = kp.publicKey.toBase58();
  const { json: n } = await api("POST", "/auth/nonce", { wallet });
  const signature = bs58.encode(nacl.sign.detached(new TextEncoder().encode(n.message), kp.secretKey));
  const { status, json } = await api("POST", "/auth/verify", {
    wallet,
    nonce: n.nonce,
    issuedAt: n.issuedAt,
    signature,
  });
  if (status !== 200) throw new Error(`SIWS failed: ${JSON.stringify(json)}`);
  return json.token;
}

function buildCheckinQr(
  walletKp: Keypair,
  eventId: string,
  nftMint: string,
  opts: { issuedAt?: number; certExpiry?: number; tamper?: boolean } = {},
): string {
  const wallet = walletKp.publicKey.toBase58();
  const ephemeral = nacl.sign.keyPair();
  const delegate = bs58.encode(ephemeral.publicKey);
  const expiresAt = opts.certExpiry ?? Math.floor(Date.now() / 1000) + 3600;
  const certMsg = `SolTimy check-in key\nwallet: ${wallet}\nkey: ${delegate}\nevent: ${eventId}\nexpires: ${expiresAt}`;
  const certSig = bs58.encode(nacl.sign.detached(new TextEncoder().encode(certMsg), walletKp.secretKey));

  const p = {
    e: eventId,
    w: wallet,
    m: nftMint,
    t: opts.issuedAt ?? Math.floor(Date.now() / 1000),
    n: Math.random().toString(36).slice(2, 10),
  };
  const payloadMsg = `timy-checkin v1|${p.e}|${p.w}|${p.m}|${p.t}|${p.n}`;
  let payloadSig = bs58.encode(nacl.sign.detached(new TextEncoder().encode(payloadMsg), ephemeral.secretKey));
  if (opts.tamper) payloadSig = bs58.encode(nacl.sign.detached(new TextEncoder().encode("evil"), ephemeral.secretKey));

  return Buffer.from(
    JSON.stringify({ p, s: payloadSig, c: { d: delegate, x: expiresAt, s: certSig } }),
  ).toString("base64url");
}

async function main(): Promise<void> {
  const seedPath = path.join(serverRoot, "seed-output.json");
  if (!fs.existsSync(seedPath)) {
    console.error("Run `npm run seed:collection` first (seed-output.json missing)");
    process.exit(1);
  }
  const seed = JSON.parse(fs.readFileSync(seedPath, "utf8"));
  const connection = new Connection(RPC_URL, "confirmed");
  const host = loadOrCreateKeypair("e2e-host.json");
  const buyer = loadOrCreateKeypair("e2e-buyer.json");

  console.log("\n[1] health + SIWS");
  const health = await api("GET", "/health");
  check(health.json?.ok === true, "server is up");
  const badSig = await api("POST", "/auth/verify", {
    wallet: host.publicKey.toBase58(),
    nonce: "deadbeef",
    issuedAt: new Date().toISOString(),
    signature: bs58.encode(nacl.sign.detached(new TextEncoder().encode("x"), host.secretKey)),
  });
  check(badSig.status === 400, "bogus nonce rejected");
  const hostToken = await siws(host);
  const buyerToken = await siws(buyer);
  check(Boolean(hostToken && buyerToken), "host + buyer signed in via SIWS");

  console.log("\n[2] profiles");
  const prof = await api("PATCH", "/me", { displayName: "E2E Host", bio: "smoke test" }, hostToken);
  check(prof.json?.user?.displayName === "E2E Host", "profile updated");
  await api("PATCH", "/me", { displayName: "E2E Buyer" }, buyerToken);

  console.log("\n[3] event creation with collection verification");
  const badCol = await api(
    "POST",
    "/events",
    {
      title: "Bad",
      description: "",
      startAt: new Date(Date.now() + 86400_000).toISOString(),
      durationMinutes: 60,
      locationName: "X",
      locationAddress: "Y",
      priceLamports: 0,
      collectionAddress: Keypair.generate().publicKey.toBase58(),
    },
    hostToken,
  );
  check(badCol.status === 400, "random address rejected as collection");

  const create = await api(
    "POST",
    "/events",
    {
      title: "SolTimy E2E Meetup",
      description: "Smoke-test event",
      startAt: new Date(Date.now() + 86400_000).toISOString(),
      durationMinutes: 120,
      locationName: "Lisbon",
      locationAddress: "Rua Secreta 42, Lisbon",
      priceLamports: 0,
      collectionAddress: seed.collectionAddress,
      sellMode: "treasury",
      status: "published",
    },
    hostToken,
  );
  check(create.status === 200 || create.status === 201, `event created (${JSON.stringify(create.json).slice(0, 120)})`);
  const eventId = create.json.event.id;
  check(create.json.event.collectionName === seed.collectionName, "collection name read from chain");

  console.log("\n[4] token gating");
  const anon = await api("GET", `/events/${eventId}`);
  check(anon.json.gated === null && !anon.json.event.startAt, "anonymous sees teaser only");
  check(typeof anon.json.event.startDay === "string", "teaser has day, not exact time");
  const asHost = await api("GET", `/events/${eventId}`, undefined, hostToken);
  check(asHost.json.viewer.isHost && asHost.json.gated?.locationAddress, "host sees gated content");
  check(asHost.json.inventory?.remaining === seed.assets.length, `inventory = ${seed.assets.length} from chain`);
  const asBuyerBefore = await api("GET", `/events/${eventId}`, undefined, buyerToken);
  check(!asBuyerBefore.json.viewer.isHolder && asBuyerBefore.json.gated === null, "non-holder is gated out");

  console.log("\n[5] free-ticket order → real NFT transfer on devnet");
  const order = await api("POST", `/events/${eventId}/orders`, {}, buyerToken);
  check(order.status === 201, "order accepted");
  check(order.json.order.status === "fulfilled", "free order fulfilled synchronously");
  check(Boolean(order.json.order.transferSig), `transfer sig: ${order.json.order.transferSig?.slice(0, 20)}...`);
  const dup = await api("POST", `/events/${eventId}/orders`, {}, buyerToken);
  check(dup.status === 409, "second free ticket for same wallet rejected");

  let holderView: any = null;
  for (let i = 0; i < 5; i++) {
    const r = await api("GET", `/events/${eventId}`, undefined, buyerToken);
    if (r.json.viewer.isHolder) {
      holderView = r.json;
      break;
    }
    await new Promise((res) => setTimeout(res, 2000));
  }
  check(holderView?.viewer.isHolder, "buyer now recognized as holder via chain read");
  check(holderView.gated?.startAt && holderView.gated?.participants?.length === 1, "gated content unlocked for holder");

  const myTickets = await api("GET", "/me/tickets", undefined, buyerToken);
  const ticket = myTickets.json.tickets?.[0];
  check(ticket?.event?.id === eventId, "ticket in My Tickets");

  console.log("\n[6] door check-in — all scanner states");
  const buyerScan = await api("POST", `/events/${eventId}/checkin`, { qr: buildCheckinQr(buyer, eventId, ticket.nftMint) }, buyerToken);
  check(buyerScan.status === 403, "non-host cannot run the scanner");

  const stale = await api(
    "POST",
    `/events/${eventId}/checkin`,
    { qr: buildCheckinQr(buyer, eventId, ticket.nftMint, { issuedAt: Math.floor(Date.now() / 1000) - 300 }) },
    hostToken,
  );
  check(stale.json.status === "expired", "stale QR → expired");

  const tampered = await api(
    "POST",
    `/events/${eventId}/checkin`,
    { qr: buildCheckinQr(buyer, eventId, ticket.nftMint, { tamper: true }) },
    hostToken,
  );
  check(tampered.json.status === "invalid", "tampered payload → invalid");

  const nonHolderQr = buildCheckinQr(host, eventId, ticket.nftMint); // host doesn't own the buyer's NFT
  const nonHolder = await api("POST", `/events/${eventId}/checkin`, { qr: nonHolderQr }, hostToken);
  check(nonHolder.json.status === "not_holder", "QR from wallet that doesn't own the NFT → not_holder");

  const admit = await api(
    "POST",
    `/events/${eventId}/checkin`,
    { qr: buildCheckinQr(buyer, eventId, ticket.nftMint) },
    hostToken,
  );
  check(admit.json.status === "admitted", "valid QR → admitted ✅");
  check(admit.json.attendee?.displayName === "E2E Buyer", "attendee profile returned");

  const again = await api(
    "POST",
    `/events/${eventId}/checkin`,
    { qr: buildCheckinQr(buyer, eventId, ticket.nftMint) },
    hostToken,
  );
  check(again.json.status === "already_checked_in", "re-scan → already_checked_in");

  const dash = await api("GET", `/events/${eventId}/dashboard`, undefined, hostToken);
  check(dash.json.soldCount === 1 && dash.json.checkedInCount === 1, "dashboard counts correct");
  check(dash.json.inventory.available.length === seed.assets.length - 1, "inventory decremented on chain");

  console.log("\n[7] paid flow (needs faucet SOL for buyer — skipped gracefully if dry)");
  let buyerBalance = await connection.getBalance(buyer.publicKey);
  if (buyerBalance < 0.02 * LAMPORTS_PER_SOL) {
    try {
      const sig = await connection.requestAirdrop(buyer.publicKey, 0.1 * LAMPORTS_PER_SOL);
      await connection.confirmTransaction(sig, "confirmed");
      buyerBalance = await connection.getBalance(buyer.publicKey);
    } catch {
      /* faucet dry */
    }
  }
  if (buyerBalance >= 0.02 * LAMPORTS_PER_SOL) {
    const paidEvt = await api(
      "POST",
      "/events",
      {
        title: "SolTimy E2E Paid",
        description: "Paid smoke-test",
        startAt: new Date(Date.now() + 86400_000).toISOString(),
        durationMinutes: 60,
        locationName: "Berlin",
        locationAddress: "Geheimstr. 1",
        priceLamports: 5_000_000, // 0.005 SOL
        collectionAddress: seed.collectionAddress,
        payoutWallet: host.publicKey.toBase58(),
        sellMode: "treasury",
      },
      hostToken,
    );
    const paidEventId = paidEvt.json.event.id;
    const paidOrder = await api("POST", `/events/${paidEventId}/orders`, {}, buyerToken);
    check(paidOrder.json.order.status === "pending" && paidOrder.json.payment?.memo, "paid order pending with payment intent");

    const noPay = await api("POST", `/orders/${paidOrder.json.order.id}/confirm`, { signature: bs58.encode(nacl.randomBytes(64)) }, buyerToken);
    check(noPay.status === 400, "confirm with fake signature rejected");

    const tx = new Transaction().add(
      SystemProgram.transfer({
        fromPubkey: buyer.publicKey,
        toPubkey: host.publicKey,
        lamports: paidOrder.json.payment.lamports,
      }),
      new TransactionInstruction({
        keys: [],
        programId: MEMO_PROGRAM,
        data: Buffer.from(paidOrder.json.payment.memo, "utf8"),
      }),
    );
    const paySig = await sendAndConfirmTransaction(connection, tx, [buyer]);
    const confirm = await api("POST", `/orders/${paidOrder.json.order.id}/confirm`, { signature: paySig }, buyerToken);
    check(confirm.json.order?.status === "fulfilled", "paid order confirmed + NFT delivered");
    const reconfirm = await api("POST", `/orders/${paidOrder.json.order.id}/confirm`, { signature: paySig }, buyerToken);
    check(reconfirm.json.order?.status === "fulfilled", "confirm is idempotent");
  } else {
    console.log("  (devnet faucet dry — paid flow not exercised)");
  }

  console.log(`\nALL PASSED (${passed} checks)`);
}

main().catch((e) => {
  console.error(e);
  process.exit(1);
});
