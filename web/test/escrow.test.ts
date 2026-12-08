/**
 * Byte-level contract tests for web/src/lib/escrow.ts against
 * docs/ARCHITECTURE-rust.md §1. Run: `npm test -w web` (Node ≥ 22.6 type stripping).
 *
 * PDA vectors were produced independently by the Rust implementation in
 * solana-cli 4.1.1:
 *   solana find-program-derived-address 8M89… string:sale hex:<sha256(eventId)>
 *   solana find-program-derived-address 8M89… string:receipt pubkey:<sale> pubkey:<buyer>
 */
import { test } from "node:test";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import bs58 from "bs58";
import { Keypair, PublicKey, SystemProgram } from "@solana/web3.js";
import {
  ACCOUNT_DISCRIMINATORS,
  ACCOUNT_ORDER,
  ESCROW_PROGRAM_ID,
  EVENT_DISCRIMINATORS,
  IX_DISCRIMINATORS,
  MPL_CORE_PROGRAM_ID,
  buyIx,
  coreAssetFilters,
  createSaleIx,
  decodeCoreAsset,
  decodeCoreCollection,
  decodeOrderRef,
  decodeSale,
  depositIx,
  describeEscrowError,
  encodeBuyData,
  encodeCreateSaleData,
  encodeOrderRef,
  encodeUpdateSaleData,
  eventIdFor,
  extractCustomErrorCode,
  findReceiptPda,
  findSalePda,
  fromHex,
  orderRefForOrder,
  saleRemaining,
  toHex,
  updateSaleIx,
  verifyDiscriminators,
  withdrawIx,
} from "../src/lib/escrow.ts";

const nodeSha = (s: string) => createHash("sha256").update(s).digest();
const hex = (b: Uint8Array) => Buffer.from(b).toString("hex");
const le = (n: bigint, bytes: number) => {
  const b = Buffer.alloc(bytes);
  if (bytes === 8) b.writeBigUInt64LE(n);
  else if (bytes === 4) b.writeUInt32LE(Number(n));
  else b.writeUInt16LE(Number(n));
  return b.toString("hex");
};

test("program id matches the contract", () => {
  assert.equal(ESCROW_PROGRAM_ID.toBase58(), "8M89GNxqsGKevFWS1CfwsGgcq3iQnon28yKzajYRz8UV");
  assert.equal(MPL_CORE_PROGRAM_ID.toBase58(), "CoREENxT6tW1HoK8ypY1SxRMZTcVPm7R94rH4PZNhX7d");
});

test("precomputed discriminators == sha256('<ns>:<name>')[..8] (node:crypto)", async () => {
  for (const [name, d] of Object.entries(IX_DISCRIMINATORS)) {
    assert.equal(hex(d), nodeSha(`global:${name}`).subarray(0, 8).toString("hex"), name);
  }
  for (const [name, d] of Object.entries(ACCOUNT_DISCRIMINATORS)) {
    assert.equal(hex(d), nodeSha(`account:${name}`).subarray(0, 8).toString("hex"), name);
  }
  for (const [name, d] of Object.entries(EVENT_DISCRIMINATORS)) {
    assert.equal(hex(d), nodeSha(`event:${name}`).subarray(0, 8).toString("hex"), name);
  }
  await verifyDiscriminators(); // same check through WebCrypto, as the browser runs it
});

test("eventId = sha256(utf8(Event.id)) via WebCrypto", async () => {
  const id = "clx0evt0000demo0event0001";
  assert.equal(
    toHex(await eventIdFor(id)),
    "a1bd3bb9800df009e3a85b3ff0c93d977c0bb21184af6918cd012a28c2c63ae5",
  );
  assert.equal(toHex(await eventIdFor("évènement")), nodeSha("évènement").toString("hex"));
});

test("Sale PDA matches solana-cli vectors (seeds: sale, host, event_id)", async () => {
  // solana find-program-derived-address 8M89… string:sale pubkey:<host> hex:<sha256(id)>
  const host = new PublicKey("CoREENxT6tW1HoK8ypY1SxRMZTcVPm7R94rH4PZNhX7d");
  const vectors: Array<[string, string]> = [
    ["clx0evt0000demo0event0001", "4udD3aYUtAicjAaMtpHe2weFMigxGYegVYdcXqUDVwMS"],
    ["evt-a", "3BCw6EqBKD8wfhsUtX6UYYqoD2xa91tfQhKJ4mX5V7km"],
    ["cm4x1y2z30000abcd1234efgh", "9q7iAHAxYYq5HX7KKARMPHkTP2CVd4D3spS2reLweLmq"],
    ["x", "GHxMvZ3BjcXNwAckKpwG7skN8oR37ayKjtYRfJFvgGCd"],
  ];
  for (const [eventId, address] of vectors) {
    const [pda] = findSalePda(host, await eventIdFor(eventId));
    assert.equal(pda.toBase58(), address, eventId);
  }
  // Another host's Sale for the same event is a different account (no squatting).
  const other = Keypair.generate().publicKey;
  assert.notEqual(findSalePda(other, await eventIdFor("x"))[0].toBase58(), vectors[3][1]);
  assert.throws(() => findSalePda(host, new Uint8Array(31)), /32 bytes/);
});

test("Receipt PDA matches solana-cli vectors", () => {
  const sale = new PublicKey("DuKKfbMekLV8vZDy9c6Ji7R1h3KdgeVjDgDmrmveGLv6");
  assert.equal(
    findReceiptPda(sale, SystemProgram.programId)[0].toBase58(),
    "5q1mGRFZZS27dWTYKru6AjdUxSWE2mLrh4uJh1yGXg5W",
  );
  assert.equal(
    findReceiptPda(sale, MPL_CORE_PROGRAM_ID)[0].toBase58(),
    "4EmdPZaXgMf6roZdsnjFwgHWkDY2E7NCrAvRCPFnRmpq",
  );
});

test("order_ref: utf8, zero-padded to 32, round-trips; rejects > 32 bytes", () => {
  const ref = encodeOrderRef("cm4x1y2z30000abcd1234efgh");
  assert.equal(ref.length, 32);
  assert.equal(hex(ref), Buffer.from("cm4x1y2z30000abcd1234efgh").toString("hex") + "00".repeat(7));
  assert.equal(decodeOrderRef(ref), "cm4x1y2z30000abcd1234efgh");
  assert.equal(encodeOrderRef("a".repeat(32)).length, 32);
  assert.throws(() => encodeOrderRef("a".repeat(33)), RangeError);
  assert.throws(() => encodeOrderRef(""), RangeError);
  assert.throws(() => encodeOrderRef("a\u0000b"), /NUL/);
});

test("orderRefForOrder accepts the server's hex form and rejects foreign refs", () => {
  const id = "cm4x1y2z30000abcd1234efgh";
  const hexRef = Buffer.from(id).toString("hex") + "00".repeat(7); // server orderRefToHex(id)
  assert.equal(hex(orderRefForOrder(id, hexRef, "hex")), hexRef);
  assert.equal(hex(orderRefForOrder(id, hexRef)), hexRef); // encoding sniffed
  assert.equal(hex(orderRefForOrder(id, id, "utf8")), hexRef);
  assert.equal(hex(orderRefForOrder(id)), hexRef);
  const other = Buffer.from("cm4x1y2z30000abcd1234efgX").toString("hex") + "00".repeat(7);
  assert.throws(() => orderRefForOrder(id, other, "hex"), /does not match/);
  assert.throws(() => orderRefForOrder(id, "zz", "hex"), /invalid hex/);
});

test("create_sale data: disc | event_id[32] | u64 LE | u16 LE", () => {
  const eventId = Uint8Array.from({ length: 32 }, (_, i) => i);
  const data = encodeCreateSaleData({ eventId, priceLamports: 1_500_000_000n, maxPerWallet: 2 });
  assert.equal(
    hex(data),
    "89c57cf5fe23110c" + hex(eventId) + le(1_500_000_000n, 8) + "0200",
  );
  assert.equal(data.length, 8 + 32 + 8 + 2);
  // u64 max survives (bigint, no float rounding)
  const max = encodeCreateSaleData({ eventId, priceLamports: 0xffff_ffff_ffff_ffffn, maxPerWallet: 0xffff });
  assert.equal(hex(max.subarray(40)), "ffffffffffffffffffff");
  assert.throws(() => encodeCreateSaleData({ eventId, priceLamports: -1n, maxPerWallet: 0 }), RangeError);
  assert.throws(() => encodeCreateSaleData({ eventId, priceLamports: 0n, maxPerWallet: 70_000 }), RangeError);
});

test("update_sale data: Option<u64> | Option<u16> | Option<bool>", () => {
  const disc = "97f7154be47cc313";
  assert.equal(hex(encodeUpdateSaleData({})), disc + "00" + "00" + "00");
  assert.equal(hex(encodeUpdateSaleData({ paused: true })), disc + "00" + "00" + "0101");
  assert.equal(hex(encodeUpdateSaleData({ paused: false })), disc + "00" + "00" + "0100");
  assert.equal(
    hex(encodeUpdateSaleData({ priceLamports: 42n, maxPerWallet: 3, paused: null })),
    disc + "01" + le(42n, 8) + "01" + "0300" + "00",
  );
});

test("buy data: disc | order_ref[32] | max_price_lamports u64 LE", () => {
  const ref = encodeOrderRef("order1");
  assert.equal(hex(encodeBuyData(ref, 0x0102030405060708n)), "66063d1201daebea" + hex(ref) + "0807060504030201");
  assert.equal(encodeBuyData(ref, 0n).length, 48);
  assert.throws(() => encodeBuyData(ref, -1n), RangeError);
  assert.throws(() => encodeBuyData(ref, 1n << 64n), RangeError);
});

/** Account metas follow ACCOUNT_ORDER exactly with the declared signer/writable flags. */
function assertMetas(
  ixName: keyof typeof ACCOUNT_ORDER,
  keys: Array<{ pubkey: PublicKey; isSigner: boolean; isWritable: boolean }>,
  expected: PublicKey[],
) {
  const spec = ACCOUNT_ORDER[ixName];
  assert.equal(keys.length, spec.length, `${ixName} account count`);
  keys.forEach((k, i) => {
    assert.ok(k.pubkey.equals(expected[i]), `${ixName}[${i}] ${spec[i].name}`);
    assert.equal(k.isSigner, spec[i].signer, `${ixName}[${i}] signer`);
    assert.equal(k.isWritable, spec[i].writable, `${ixName}[${i}] writable`);
  });
}

test("instruction builders: program id, account order and flags", async () => {
  const host = Keypair.generate().publicKey;
  const buyer = Keypair.generate().publicKey;
  const payout = Keypair.generate().publicKey;
  const collection = Keypair.generate().publicKey;
  const asset = Keypair.generate().publicKey;
  const eventId = await eventIdFor("evt-a");
  const [sale] = findSalePda(host, eventId);
  const sys = SystemProgram.programId;

  // Flag table mirrors the program's #[derive(Accounts)] structs
  // (escrow/programs/timy-escrow/src/instructions/*.rs).
  assert.deepEqual(
    ACCOUNT_ORDER.buy.map((a) => `${a.name}:${a.signer ? "s" : ""}${a.writable ? "w" : ""}`),
    ["buyer:sw", "sale:w", "payout:w", "collection:", "asset:w", "receipt:w", "mpl_core_program:", "system_program:"],
  );
  assert.deepEqual(
    ACCOUNT_ORDER.create_sale.map((a) => `${a.name}:${a.signer ? "s" : ""}${a.writable ? "w" : ""}`),
    ["host:sw", "payout:", "collection:", "sale:w", "system_program:"],
  );
  for (const name of ["deposit", "withdraw"] as const) {
    assert.deepEqual(
      ACCOUNT_ORDER[name].map((a) => `${a.name}:${a.signer ? "s" : ""}${a.writable ? "w" : ""}`),
      ["host:sw", "sale:w", "collection:", "asset:w", "mpl_core_program:", "system_program:"],
    );
  }
  assert.deepEqual(
    ACCOUNT_ORDER.update_sale.map((a) => `${a.name}:${a.signer ? "s" : ""}${a.writable ? "w" : ""}`),
    ["host:s", "sale:w"],
  );

  const cs = createSaleIx({ host, payout, collection, eventId, priceLamports: 5n, maxPerWallet: 1 });
  assert.ok(cs.programId.equals(ESCROW_PROGRAM_ID));
  assertMetas("create_sale", cs.keys, [host, payout, collection, sale, sys]);
  assert.equal(hex(cs.data), hex(encodeCreateSaleData({ eventId, priceLamports: 5n, maxPerWallet: 1 })));

  const dep = depositIx({ host, sale, asset, collection });
  assertMetas("deposit", dep.keys, [host, sale, collection, asset, MPL_CORE_PROGRAM_ID, sys]);
  assert.equal(hex(dep.data), "f223c68952e1f2b6");

  const wd = withdrawIx({ host, sale, asset, collection });
  assertMetas("withdraw", wd.keys, [host, sale, collection, asset, MPL_CORE_PROGRAM_ID, sys]);
  assert.equal(hex(wd.data), "b712469c946da122");

  const up = updateSaleIx({ host, sale, paused: true });
  assertMetas("update_sale", up.keys, [host, sale]);
  assert.equal(hex(up.data), "97f7154be47cc313" + "0000" + "0101");

  const orderRef = encodeOrderRef("cm4x1y2z30000abcd1234efgh");
  const b = buyIx({ buyer, sale, payout, asset, collection, orderRef, maxPriceLamports: 5n });
  const [receipt] = findReceiptPda(sale, buyer);
  assertMetas("buy", b.keys, [buyer, sale, payout, collection, asset, receipt, MPL_CORE_PROGRAM_ID, sys]);
  assert.equal(hex(b.data), "66063d1201daebea" + hex(orderRef) + "0500000000000000");
});

test("decodeSale reads the contract layout", () => {
  const host = Keypair.generate().publicKey;
  const payout = Keypair.generate().publicKey;
  const collection = Keypair.generate().publicKey;
  const eventId = fromHex("7ed0d75e573e072de39c199b0828e34825a8e22a5ce75c1561677c46a430b106");
  const buf = Buffer.concat([
    Buffer.from(ACCOUNT_DISCRIMINATORS.Sale),
    host.toBuffer(),
    payout.toBuffer(),
    collection.toBuffer(),
    Buffer.from(eventId),
    Buffer.from(le(2_000_000n, 8), "hex"),
    Buffer.from(le(4n, 2), "hex"),
    Buffer.from(le(10n, 4), "hex"),
    Buffer.from(le(3n, 4), "hex"),
    Buffer.from(le(1n, 4), "hex"),
    Buffer.from([1, 254]),
  ]);
  const s = decodeSale(buf);
  assert.ok(s.host.equals(host) && s.payout.equals(payout) && s.collection.equals(collection));
  assert.equal(toHex(s.eventId), toHex(eventId));
  assert.equal(s.priceLamports, 2_000_000n);
  assert.deepEqual([s.maxPerWallet, s.listed, s.sold, s.withdrawn, s.paused, s.bump], [4, 10, 3, 1, true, 254]);
  assert.equal(saleRemaining(s), 6);

  const wrongDisc = Buffer.from(buf);
  wrongDisc[0] ^= 0xff;
  assert.throws(() => decodeSale(wrongDisc), /not a timy_escrow Sale/);
  assert.throws(() => decodeSale(buf.subarray(0, buf.length - 1)), /too short/);
});

function borshString(s: string) {
  const b = Buffer.from(s, "utf8");
  return Buffer.concat([Buffer.from(le(BigInt(b.length), 4), "hex"), b]);
}

test("Core AssetV1 / CollectionV1 decoding and GPA filters", () => {
  const owner = Keypair.generate().publicKey;
  const collection = Keypair.generate().publicKey;
  const asset = Buffer.concat([
    Buffer.from([1]),
    owner.toBuffer(),
    Buffer.from([2]),
    collection.toBuffer(),
    borshString("Ticket #7"),
    borshString("https://example.org/7.json"),
    Buffer.from([0]), // seq: None
  ]);
  const a = decodeCoreAsset("A", asset);
  assert.ok(a.owner.equals(owner));
  assert.equal(a.updateAuthority.kind, "collection");
  assert.ok(a.updateAuthority.kind === "collection" && a.updateAuthority.address.equals(collection));
  assert.equal(a.name, "Ticket #7");
  assert.equal(a.uri, "https://example.org/7.json");

  const noUa = Buffer.concat([Buffer.from([1]), owner.toBuffer(), Buffer.from([0]), borshString("n"), borshString("u")]);
  assert.equal(decodeCoreAsset("B", noUa).updateAuthority.kind, "none");
  assert.throws(() => decodeCoreAsset("C", Buffer.from([5])), /AssetV1/);

  const ua = Keypair.generate().publicKey;
  const col = Buffer.concat([
    Buffer.from([5]),
    ua.toBuffer(),
    borshString("World Cup Party"),
    borshString("https://example.org/c.json"),
    Buffer.from(le(12n, 4), "hex"),
    Buffer.from(le(11n, 4), "hex"),
  ]);
  const c = decodeCoreCollection(col);
  assert.ok(c.updateAuthority.equals(ua));
  assert.deepEqual([c.name, c.numMinted, c.currentSize], ["World Cup Party", 12, 11]);

  // Filters select exactly: key byte, owner at 1, UpdateAuthority::Collection(c) at 33.
  const [k, o, u] = coreAssetFilters(owner, collection);
  assert.deepEqual([k.memcmp.offset, o.memcmp.offset, u.memcmp.offset], [0, 1, 33]);
  assert.equal(o.memcmp.bytes, owner.toBase58());
  // The asset fixture matches every filter's bytes at its offset.
  for (const f of [k, o, u]) {
    const want = bs58.decode(f.memcmp.bytes);
    assert.equal(hex(asset.subarray(f.memcmp.offset, f.memcmp.offset + want.length)), hex(want));
  }
});

test("custom error extraction from wallet/RPC shapes", () => {
  assert.equal(extractCustomErrorCode({ InstructionError: [0, { Custom: 6004 }] }), 6004);
  assert.equal(
    extractCustomErrorCode(new Error("Transaction simulation failed: custom program error: 0x1770")),
    6000,
  );
  assert.equal(
    extractCustomErrorCode({ logs: ["Program log: AnchorError ... Error Number: 6002. Error Message: x"] }),
    6002,
  );
  assert.equal(extractCustomErrorCode(new Error("User rejected the request")), null);
  assert.match(describeEscrowError({ InstructionError: [1, { Custom: 6004 }] }) ?? "", /limit per wallet/);
  assert.equal(describeEscrowError({ InstructionError: [0, { Custom: 1 }] }), null);
  for (const code of [6008, 6009, 6010, 6011]) {
    assert.ok(describeEscrowError({ InstructionError: [0, { Custom: code }] }), `message for ${code}`);
  }
  assert.match(describeEscrowError({ InstructionError: [0, { Custom: 6008 }] }) ?? "", /price/i);
  assert.equal(describeEscrowError({ InstructionError: [0, { Custom: 6012 }] }), null);
});
