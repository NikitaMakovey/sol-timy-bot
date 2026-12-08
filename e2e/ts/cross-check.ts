/**
 * Cross-client oracle for e2e/tests: reads one JSON request on stdin, runs the
 * *TypeScript* escrow helpers (server/src/lib/escrow.ts and web/src/lib/escrow.ts)
 * on it and prints their results as JSON, so the Rust side can compare them
 * byte-for-byte with escrow/client (the program's source of truth).
 *
 * Run from the repo root: node_modules/.bin/tsx e2e/ts/cross-check.ts < req.json
 */
import { PublicKey, type TransactionInstruction } from "@solana/web3.js";
import * as server from "../../server/src/lib/escrow.ts";
import * as web from "../../web/src/lib/escrow.ts";

interface Request {
  host: string;
  payout: string;
  collection: string;
  asset: string;
  buyer: string;
  serverEventId: string;
  orderId: string;
  priceLamports: string;
  maxPerWallet: number;
  /** base64 of a real Sale account (optional). */
  saleAccount?: string;
  /** log messages of a real buy tx (optional). */
  logs?: string[];
}

const ixJson = (ix: TransactionInstruction) => ({
  programId: ix.programId.toBase58(),
  keys: ix.keys.map((k) => ({ pubkey: k.pubkey.toBase58(), isSigner: k.isSigner, isWritable: k.isWritable })),
  data: Buffer.from(ix.data).toString("base64"),
});

const jsonSafe = (v: unknown): unknown =>
  JSON.parse(JSON.stringify(v, (_k, x) => (typeof x === "bigint" ? x.toString() : x instanceof PublicKey ? x.toBase58() : x instanceof Uint8Array ? Buffer.from(x).toString("hex") : x)));

async function main() {
  const chunks: Buffer[] = [];
  for await (const c of process.stdin) chunks.push(c as Buffer);
  const req = JSON.parse(Buffer.concat(chunks).toString("utf8")) as Request;
  const pk = (s: string) => new PublicKey(s);

  await web.verifyDiscriminators();
  const webEventId = await web.eventIdFor(req.serverEventId);
  const [webSale] = web.findSalePda(pk(req.host), webEventId);
  const [serverSale] = server.deriveSalePda(pk(req.host), req.serverEventId);
  const [webReceipt] = web.findReceiptPda(webSale, pk(req.buyer));
  const [serverReceipt] = server.deriveReceiptPda(serverSale, pk(req.buyer));
  const orderRef = web.encodeOrderRef(req.orderId);
  const common = { host: pk(req.host), sale: webSale, collection: pk(req.collection), asset: pk(req.asset) };

  const out: Record<string, unknown> = {
    eventIdHex: { server: server.eventIdHex(req.serverEventId), web: web.toHex(webEventId) },
    sale: { server: serverSale.toBase58(), web: webSale.toBase58() },
    receipt: { server: serverReceipt.toBase58(), web: webReceipt.toBase58() },
    orderRefHex: { server: server.orderRefToHex(req.orderId), web: web.toHex(orderRef) },
    ix: {
      server_buy: ixJson(
        server.buildBuyInstruction({
          buyer: pk(req.buyer),
          sale: serverSale,
          payout: pk(req.payout),
          collection: pk(req.collection),
          asset: pk(req.asset),
          orderId: req.orderId,
          maxPriceLamports: BigInt(req.priceLamports),
        }),
      ),
      web_buy: ixJson(
        web.buyIx({
          buyer: pk(req.buyer),
          sale: webSale,
          payout: pk(req.payout),
          collection: pk(req.collection),
          asset: pk(req.asset),
          orderRef,
          maxPriceLamports: BigInt(req.priceLamports),
        }),
      ),
      web_create_sale: ixJson(
        web.createSaleIx({
          host: pk(req.host),
          payout: pk(req.payout),
          collection: pk(req.collection),
          eventId: webEventId,
          priceLamports: BigInt(req.priceLamports),
          maxPerWallet: req.maxPerWallet,
        }),
      ),
      web_update_sale: ixJson(
        web.updateSaleIx({ host: pk(req.host), sale: webSale, priceLamports: BigInt(req.priceLamports), maxPerWallet: null, paused: true }),
      ),
      web_deposit: ixJson(web.depositIx(common)),
      web_withdraw: ixJson(web.withdrawIx(common)),
    },
  };
  if (req.saleAccount) {
    const bytes = Buffer.from(req.saleAccount, "base64");
    out.saleAccount = { server: jsonSafe(server.decodeSaleAccount(bytes)), web: jsonSafe(web.decodeSale(bytes)) };
  }
  if (req.logs) {
    out.purchases = jsonSafe(server.ticketPurchasedFromLogs(req.logs));
  }
  process.stdout.write(JSON.stringify(out));
}

main().catch((e) => {
  console.error(e);
  process.exit(1);
});
