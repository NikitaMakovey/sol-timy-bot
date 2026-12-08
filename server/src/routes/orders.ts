import type { FastifyInstance } from "fastify";
import type { Event, Order } from "@prisma/client";
import { PublicKey } from "@solana/web3.js";
import { db } from "../db.js";
import { requireAuth, walletOf } from "../plugins/auth.js";
import { AppError, badRequest, conflict, forbidden, notFound } from "../lib/errors.js";
import { getInventory, RESERVATION_TTL_MS } from "../lib/inventory.js";
import { getAssetInfo } from "../lib/assets.js";
import { withLock } from "../lib/locks.js";
import { teaserEvent } from "../lib/serialize.js";
import { applyEscrowPurchase } from "../lib/fulfillment.js";
import {
  buildBuyInstruction,
  deriveReceiptPda,
  escrowProgramId,
  eventIdHex,
  instructionJson,
  orderRefToHex,
  ticketPurchasedFromLogs,
  type SaleAccount,
} from "../lib/escrow.js";
import type { Services } from "../services.js";

const ACTIVE_ORDER = ["pending", "fulfilled"];

/** Loads and sanity-checks the on-chain Sale backing an escrow event. */
async function loadEscrowSale(services: Services, event: Event): Promise<{ sale: PublicKey; account: SaleAccount }> {
  const sale = new PublicKey(event.escrowSale);
  const account = await services.fetchSaleAccount(sale);
  if (!account) {
    throw conflict(
      "sale_not_initialized",
      "The host has not created the on-chain sale yet (timy_escrow::create_sale)",
    );
  }
  if (
    account.eventIdHex !== eventIdHex(event.id) ||
    account.collection !== event.collectionAddress ||
    account.host !== event.hostWallet ||
    account.payout !== event.payoutWallet
  ) {
    throw conflict("sale_mismatch", "On-chain sale does not belong to this event");
  }
  if (account.paused) throw conflict("sale_paused", "Sales are paused by the host");
  return { sale, account };
}

/** Free tickets and `max_per_wallet` are enforced off-chain too, so a buyer can't hoard reservations. */
async function assertWalletAllowance(eventId: string, buyer: string, limit: number, code: string, msg: string) {
  if (limit <= 0) return;
  const [orders, held] = await Promise.all([
    db.order.count({ where: { eventId, buyerWallet: buyer, status: { in: ACTIVE_ORDER } } }),
    db.ticket.count({ where: { eventId, wallet: buyer } }),
  ]);
  if (Math.max(orders, held) >= limit) throw conflict(code, msg);
}

/** Reserve one asset for `buyer` (serialized per event so concurrent buyers get different assets). */
async function reserveOrder(event: Event, buyer: string, priceLamports: bigint) {
  return withLock(`event:${event.id}`, async () => {
    const inv = await getInventory(event);
    const pick = inv.available[0];
    if (!pick) throw conflict("sold_out", "No tickets remaining");
    return db.order.create({
      data: { eventId: event.id, buyerWallet: buyer, status: "pending", priceLamports, nftMint: pick.id },
    });
  });
}

function orderJson(o: Order) {
  return {
    id: o.id,
    eventId: o.eventId,
    status: o.status,
    priceLamports: Number(o.priceLamports),
    nftMint: o.nftMint,
    buySig: o.buySig,
    failReason: o.failReason,
    createdAt: o.createdAt,
  };
}

export async function orderRoutes(app: FastifyInstance): Promise<void> {
  /**
   * Reserve one asset held by the event's Sale PDA and return the
   * `timy_escrow::buy` instruction for the buyer to sign (spec §6.3).
   */
  app.post("/events/:id/orders", { preHandler: requireAuth }, async (req, reply) => {
    const { id } = req.params as { id: string };
    const event = await db.event.findUnique({ where: { id } });
    if (!event || event.status !== "published") throw notFound("Event not found");
    const res = await createEscrowOrder(app.services, event, walletOf(req));
    reply.code(201);
    return res;
  });

  /**
   * Webhook fallback: the buyer reports its confirmed `buy` signature; the
   * server verifies the `TicketPurchased` event in the tx logs itself.
   * Idempotent with the indexer webhook.
   */
  app.post("/orders/:id/confirm", { preHandler: requireAuth }, async (req) => {
    const { id } = req.params as { id: string };
    const { signature } = (req.body ?? {}) as { signature?: string };
    const order = await db.order.findUnique({ where: { id }, include: { event: true } });
    if (!order) throw notFound("Order not found");
    if (order.buyerWallet !== walletOf(req)) throw forbidden("Not your order");

    if (order.status === "fulfilled") return { order: orderJson(order) };
    if (signature !== undefined && (typeof signature !== "string" || signature.length > 128)) {
      throw badRequest("bad_request", "signature must be a base58 transaction signature");
    }
    return { order: orderJson(await confirmEscrowOrder(app.services, order, order.event, signature)) };
  });

  /**
   * Buyer abandons a pending order (buy tx failed, was rejected or
   * never sent): releases the reservation and the per-wallet allowance at
   * once instead of after the 15-minute TTL. If the buy did land, the
   * webhook / `/confirm` still fulfills it (chain is the truth).
   */
  app.post("/orders/:id/cancel", { preHandler: requireAuth }, async (req) => {
    const { id } = req.params as { id: string };
    const order = await db.order.findUnique({ where: { id } });
    if (!order) throw notFound("Order not found");
    if (order.buyerWallet !== walletOf(req)) throw forbidden("Not your order");
    if (order.status === "failed" && order.failReason === "cancelled") return { order: orderJson(order) };
    const { count } = await db.order.updateMany({
      where: { id, status: "pending" },
      data: { status: "failed", failReason: "cancelled", closedAt: new Date() },
    });
    const now = await db.order.findUniqueOrThrow({ where: { id } });
    if (count === 0) throw conflict("not_cancellable", `Order is ${now.status}`);
    return { order: orderJson(now) };
  });

  app.get("/orders/:id", { preHandler: requireAuth }, async (req) => {
    const { id } = req.params as { id: string };
    const order = await db.order.findUnique({ where: { id }, include: { event: true } });
    if (!order) throw notFound("Order not found");
    const me = walletOf(req);
    if (order.buyerWallet !== me && order.event.hostWallet !== me) throw forbidden("Not your order");
    return { order: orderJson(order) };
  });

  /** My Tickets (spec §6.3 step 5). */
  app.get("/me/tickets", { preHandler: requireAuth }, async (req) => {
    const tickets = await db.ticket.findMany({
      where: { wallet: walletOf(req) },
      include: { event: { include: { host: true } } },
      orderBy: { acquiredAt: "desc" },
    });
    return {
      tickets: tickets.map((t) => ({
        id: t.id,
        nftMint: t.nftMint,
        acquiredAt: t.acquiredAt,
        checkedInAt: t.checkedInAt,
        event: teaserEvent(t.event),
      })),
    };
  });
}

/**
 * Reserve an asset held by the Sale PDA and hand the client everything it
 * needs to sign `timy_escrow::buy` itself. Payment + delivery then happen
 * atomically on chain; the server learns about it from the indexer webhook
 * (or `/confirm` as a fallback).
 *
 * `orderRef` is the 32-byte `order_ref` as lowercase hex (64 chars) =
 * utf8(Order.id) zero-padded; `instruction.data` is base64.
 */
async function createEscrowOrder(services: Services, event: Event, buyer: string) {
  const { sale, account } = await loadEscrowSale(services, event);
  // A retry after a failed/abandoned buy reuses the buyer's open order
  // instead of counting it against the per-wallet allowance.
  let order = await reusePendingEscrowOrder(event, buyer, sale, account.priceLamports);
  if (!order) {
    if (account.priceLamports === 0n) {
      await assertWalletAllowance(event.id, buyer, 1, "already_claimed", "Free events are limited to one ticket per wallet");
    }
    await assertWalletAllowance(
      event.id,
      buyer,
      account.maxPerWallet,
      "wallet_limit_reached",
      `This sale is limited to ${account.maxPerWallet} ticket(s) per wallet`,
    );
    // The on-chain price is what `buy` will actually charge.
    order = await reserveOrder(event, buyer, account.priceLamports);
  }
  const asset = order.nftMint as string;
  const buyerKey = new PublicKey(buyer);
  const ix = buildBuyInstruction({
    buyer: buyerKey,
    sale,
    payout: new PublicKey(account.payout),
    collection: new PublicKey(account.collection),
    asset: new PublicKey(asset),
    orderId: order.id,
    // The quote is binding: `buy` fails with PriceChanged if the host raised it.
    maxPriceLamports: account.priceLamports,
  });

  return {
    order: orderJson(order),
    escrow: {
      mode: "escrow" as const,
      programId: escrowProgramId.toBase58(),
      sale: sale.toBase58(),
      asset,
      collection: account.collection,
      payout: account.payout,
      receipt: deriveReceiptPda(sale, buyerKey)[0].toBase58(),
      orderRef: orderRefToHex(order.id),
      orderRefEncoding: "hex" as const,
      priceLamports: Number(account.priceLamports),
      /** u64 decimal string; already encoded in `instruction.data`. */
      maxPriceLamports: account.priceLamports.toString(),
      instruction: instructionJson(ix),
    },
  };
}

/**
 * The buyer's newest unexpired pending order for this event, with a
 * reservation that is still sellable (re-reserved if its asset was sold or
 * withdrawn meanwhile). `null` if there is none.
 */
async function reusePendingEscrowOrder(
  event: Event,
  buyer: string,
  sale: PublicKey,
  priceLamports: bigint,
): Promise<Order | null> {
  return withLock(`event:${event.id}`, async () => {
    const existing = await db.order.findFirst({
      where: {
        eventId: event.id,
        buyerWallet: buyer,
        status: "pending",
        createdAt: { gte: new Date(Date.now() - RESERVATION_TTL_MS) },
      },
      orderBy: { createdAt: "desc" },
    });
    if (!existing) return null;
    let nftMint = existing.nftMint;
    const current = nftMint ? await getAssetInfo(nftMint) : null;
    const ticketed = nftMint ? await db.ticket.findUnique({ where: { nftMint } }) : null;
    if (!current || current.owner !== sale.toBase58() || ticketed) {
      const pick = (await getInventory(event)).available[0];
      if (!pick) {
        await db.order.update({
          where: { id: existing.id },
          data: { status: "failed", failReason: "sold_out", closedAt: new Date() },
        });
        throw conflict("sold_out", "No tickets remaining");
      }
      nftMint = pick.id;
    }
    return db.order.update({ where: { id: existing.id }, data: { nftMint, priceLamports } });
  });
}

/**
 * Webhook fallback: verify the buyer's `buy` tx ourselves by decoding the
 * `TicketPurchased` event from its logs (sale, buyer and order_ref must all
 * match this order), then apply it exactly like the webhook would.
 */
async function confirmEscrowOrder(
  services: Services,
  order: Order,
  event: Event,
  signature: string | undefined,
): Promise<Order> {
  if (!signature) throw badRequest("bad_request", "signature is required");

  const tx = await services.fetchTxLogs(signature);
  if (!tx) throw badRequest("purchase_not_found", "Transaction not found or not confirmed yet — try again");
  if (tx.err) throw badRequest("purchase_failed", "The buy transaction failed on-chain");

  const ref = orderRefToHex(order.id);
  const purchase = ticketPurchasedFromLogs(tx.logs).find(
    (e) => e.sale === event.escrowSale && e.buyer === order.buyerWallet && e.orderRefHex === ref,
  );
  if (!purchase) {
    throw badRequest("purchase_mismatch", "Transaction has no TicketPurchased event for this order");
  }

  const result = await applyEscrowPurchase(event, {
    orderId: order.id,
    asset: purchase.asset,
    buyer: purchase.buyer,
    signature,
  });
  if (!result.order) throw new AppError(500, "internal", "Purchase applied but order not updated");
  return result.order;
}
