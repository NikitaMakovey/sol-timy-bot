/**
 * End-to-end: the web instruction builders (src/lib/escrow.ts) against the
 * REAL timy_escrow program + REAL mpl-core on a local validator.
 *
 * Opt-in (skipped unless ESCROW_E2E_RPC is set):
 *   solana-test-validator --reset \
 *     --bpf-program 8M89GNxqsGKevFWS1CfwsGgcq3iQnon28yKzajYRz8UV escrow/target/deploy/timy_escrow.so \
 *     --bpf-program CoREENxT6tW1HoK8ypY1SxRMZTcVPm7R94rH4PZNhX7d escrow/tests/fixtures/mpl_core.so
 *   ESCROW_E2E_RPC=http://127.0.0.1:8899 npm test -w web
 *
 * Collections/assets are minted with @metaplex-foundation/mpl-core (a
 * workspace dependency of server/) — only the fixture setup uses it; every
 * timy_escrow instruction is built by the code under test.
 */
import { test } from "node:test";
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import {
  Connection,
  Keypair,
  LAMPORTS_PER_SOL,
  PublicKey,
  Transaction,
  sendAndConfirmTransaction,
  type TransactionInstruction,
} from "@solana/web3.js";
import { createUmi } from "@metaplex-foundation/umi-bundle-defaults";
import { generateSigner, keypairIdentity } from "@metaplex-foundation/umi";
import { fromWeb3JsKeypair } from "@metaplex-foundation/umi-web3js-adapters";
import { create, createCollection, fetchCollection, mplCore } from "@metaplex-foundation/mpl-core";
import {
  EVENT_DISCRIMINATORS,
  buyIx,
  bytesEqual,
  createSaleIx,
  decodeCoreAsset,
  decodeOrderRef,
  depositIx,
  encodeOrderRef,
  eventIdFor,
  extractCustomErrorCode,
  fetchCoreAssetsOwnedBy,
  fetchReceipt,
  fetchSale,
  findSalePda,
  toHex,
  updateSaleIx,
  withdrawIx,
} from "../src/lib/escrow.ts";

const RPC = process.env.ESCROW_E2E_RPC;
const PRICE = 100_000_000n; // 0.1 SOL

async function send(connection: Connection, ixs: TransactionInstruction[], signers: Keypair[]) {
  return sendAndConfirmTransaction(connection, new Transaction().add(...ixs), signers, {
    commitment: "confirmed",
  });
}

/** Run a tx expected to fail; return the decoded Anchor custom error code. */
async function failCode(connection: Connection, ixs: TransactionInstruction[], signers: Keypair[]) {
  try {
    await send(connection, ixs, signers);
  } catch (e) {
    const code = extractCustomErrorCode(e);
    assert.notEqual(code, null, `expected a program error, got: ${e instanceof Error ? e.message : e}`);
    return code;
  }
  assert.fail("transaction unexpectedly succeeded");
}

async function airdrop(connection: Connection, to: PublicKey, sol: number) {
  const sig = await connection.requestAirdrop(to, sol * LAMPORTS_PER_SOL);
  const bh = await connection.getLatestBlockhash("confirmed");
  await connection.confirmTransaction({ signature: sig, ...bh }, "confirmed");
}

async function ownerOf(connection: Connection, asset: PublicKey): Promise<PublicKey> {
  const info = await connection.getAccountInfo(asset, "confirmed");
  assert.ok(info);
  return decodeCoreAsset(asset.toBase58(), info.data).owner;
}

/** Decode `TicketPurchased` from `Program data:` logs (contract §1 Events). */
function ticketPurchasedFrom(logs: string[]) {
  for (const line of logs) {
    const m = /^Program data: (.+)$/.exec(line);
    if (!m) continue;
    const b = Buffer.from(m[1], "base64");
    if (!bytesEqual(b.subarray(0, 8), EVENT_DISCRIMINATORS.TicketPurchased)) continue;
    let o = 8;
    const pk = () => new PublicKey(b.subarray(o, (o += 32)));
    const sale = pk();
    const eventId = b.subarray(o, (o += 32));
    const asset = pk();
    const buyer = pk();
    const payout = pk();
    const price = b.readBigUInt64LE(o);
    o += 8;
    const orderRef = b.subarray(o, (o += 32));
    const sold = b.readUInt32LE(o);
    return { sale, eventId, asset, buyer, payout, price, orderRef, sold };
  }
  return null;
}

test("escrow e2e: create_sale → deposit → pause → buy → limits → withdraw → update", { skip: !RPC, timeout: 180_000 }, async () => {
  const connection = new Connection(RPC as string, "confirmed");
  const host = Keypair.generate();
  const buyer = Keypair.generate();
  const payout = Keypair.generate();
  const stranger = Keypair.generate();
  await Promise.all([airdrop(connection, host.publicKey, 10), airdrop(connection, buyer.publicKey, 10), airdrop(connection, stranger.publicKey, 1)]);

  // --- fixture: a Core collection whose update authority is the host, with 3 assets ---
  const umi = createUmi(RPC as string, "confirmed").use(mplCore()).use(keypairIdentity(fromWeb3JsKeypair(host)));
  const collectionSigner = generateSigner(umi);
  await createCollection(umi, { collection: collectionSigner, name: "E2E Tickets", uri: "https://example.org/c.json" }).sendAndConfirm(umi);
  const collectionAcc = await fetchCollection(umi, collectionSigner.publicKey);
  const assets: PublicKey[] = [];
  for (let i = 1; i <= 3; i++) {
    const a = generateSigner(umi);
    await create(umi, { asset: a, collection: collectionAcc, name: `Ticket #${i}`, uri: `https://example.org/${i}.json` }).sendAndConfirm(umi);
    assets.push(new PublicKey(a.publicKey));
  }
  const collection = new PublicKey(collectionSigner.publicKey);

  // --- create_sale ---
  const serverEventId = `e2e-${randomUUID()}`;
  const eventId = await eventIdFor(serverEventId);
  const [sale, bump] = findSalePda(host.publicKey, eventId);
  await send(
    connection,
    [createSaleIx({ host: host.publicKey, payout: payout.publicKey, collection, eventId, priceLamports: PRICE, maxPerWallet: 1 })],
    [host],
  );
  let s = await fetchSale(connection, sale);
  assert.ok(s);
  assert.ok(s.host.equals(host.publicKey) && s.payout.equals(payout.publicKey) && s.collection.equals(collection));
  assert.equal(toHex(s.eventId), toHex(eventId));
  assert.deepEqual([s.priceLamports, s.maxPerWallet, s.listed, s.sold, s.withdrawn, s.paused, s.bump], [PRICE, 1, 0, 0, 0, false, bump]);

  // --- deposit all three in ONE tx (the dashboard's "Deposit all" batching) ---
  await send(connection, assets.map((asset) => depositIx({ host: host.publicKey, sale, asset, collection })), [host]);
  s = await fetchSale(connection, sale);
  assert.equal(s?.listed, 3);
  for (const a of assets) assert.ok((await ownerOf(connection, a)).equals(sale), "Sale PDA owns deposited asset");
  const inEscrow = await fetchCoreAssetsOwnedBy(connection, sale, collection);
  assert.deepEqual(inEscrow.map((a) => a.name), ["Ticket #1", "Ticket #2", "Ticket #3"]);

  // --- pause → buy rejected with Paused (6000), nothing moves ---
  await send(connection, [updateSaleIx({ host: host.publicKey, sale, paused: true })], [host]);
  assert.equal((await fetchSale(connection, sale))?.paused, true);
  const orderRef1 = encodeOrderRef("cm4x1y2z30000abcd1234efgh");
  const buy1 = (maxPriceLamports = PRICE) =>
    buyIx({ buyer: buyer.publicKey, sale, payout: payout.publicKey, asset: assets[0], collection, orderRef: orderRef1, maxPriceLamports });
  assert.equal(await failCode(connection, [buy1()], [buyer]), 6000);
  await send(connection, [updateSaleIx({ host: host.publicKey, sale, paused: false })], [host]);

  // --- buy with a max price below the on-chain price → PriceChanged (6008), nothing moves ---
  assert.equal(await failCode(connection, [buy1(PRICE - 1n)], [buyer]), 6008);
  assert.ok((await ownerOf(connection, assets[0])).equals(sale));

  // --- buy: payment + NFT in one ix, TicketPurchased emitted ---
  const payoutBefore = await connection.getBalance(payout.publicKey, "confirmed");
  const sig = await send(connection, [buy1()], [buyer]);
  assert.ok((await ownerOf(connection, assets[0])).equals(buyer.publicKey), "buyer owns the ticket");
  assert.equal(BigInt((await connection.getBalance(payout.publicKey, "confirmed")) - payoutBefore), PRICE);
  s = await fetchSale(connection, sale);
  assert.equal(s?.sold, 1);
  assert.equal((await fetchReceipt(connection, sale, buyer.publicKey))?.count, 1);

  const tx = await connection.getTransaction(sig, { commitment: "confirmed", maxSupportedTransactionVersion: 0 });
  const ev = ticketPurchasedFrom(tx?.meta?.logMessages ?? []);
  assert.ok(ev, "TicketPurchased event in logs");
  assert.ok(ev.sale.equals(sale) && ev.asset.equals(assets[0]) && ev.buyer.equals(buyer.publicKey) && ev.payout.equals(payout.publicKey));
  assert.equal(toHex(ev.eventId), toHex(eventId));
  assert.equal(ev.price, PRICE);
  assert.equal(decodeOrderRef(ev.orderRef), "cm4x1y2z30000abcd1234efgh");
  assert.equal(ev.sold, 1);

  // --- per-wallet limit (max 1): second buy fails with WalletLimitReached, atomically ---
  const payoutMid = await connection.getBalance(payout.publicKey, "confirmed");
  const code = await failCode(
    connection,
    [buyIx({ buyer: buyer.publicKey, sale, payout: payout.publicKey, asset: assets[1], collection, orderRef: encodeOrderRef("order-2"), maxPriceLamports: PRICE })],
    [buyer],
  );
  assert.equal(code, 6004);
  assert.equal(await connection.getBalance(payout.publicKey, "confirmed"), payoutMid, "no lamports moved");
  assert.ok((await ownerOf(connection, assets[1])).equals(sale));

  // --- withdraw: non-host rejected (NotHost 6003), host gets the asset back ---
  assert.equal(
    await failCode(connection, [withdrawIx({ host: stranger.publicKey, sale, asset: assets[2], collection })], [stranger]),
    6003,
  );
  await send(connection, [withdrawIx({ host: host.publicKey, sale, asset: assets[2], collection })], [host]);
  assert.ok((await ownerOf(connection, assets[2])).equals(host.publicKey));
  s = await fetchSale(connection, sale);
  assert.deepEqual([s?.listed, s?.sold, s?.withdrawn], [3, 1, 1]);
  assert.deepEqual((await fetchCoreAssetsOwnedBy(connection, sale, collection)).map((a) => a.id), [assets[1].toBase58()]);
  assert.deepEqual((await fetchCoreAssetsOwnedBy(connection, host.publicKey, collection)).map((a) => a.id), [assets[2].toBase58()]);

  // --- update_sale with Options: only price changes ---
  await send(connection, [updateSaleIx({ host: host.publicKey, sale, priceLamports: 5n })], [host]);
  s = await fetchSale(connection, sale);
  assert.deepEqual([s?.priceLamports, s?.maxPerWallet, s?.paused], [5n, 1, false]);
});
