import type { FastifyInstance } from "fastify";
import type { Event, Order } from "@prisma/client";
import { db } from "../db.js";
import { requireAuth, walletOf } from "../plugins/auth.js";
import { AppError, badRequest, conflict, forbidden, notFound } from "../lib/errors.js";
import { getInventory, sellerWalletFor } from "../lib/inventory.js";
import { getAssetInfo } from "../lib/assets.js";
import { transferFromTreasury } from "../lib/transfer.js";
import { verifyPayment } from "../lib/payment.js";
import { withLock } from "../lib/locks.js";
import { teaserEvent } from "../lib/serialize.js";

function orderJson(o: Order) {
  return {
    id: o.id,
    eventId: o.eventId,
    status: o.status,
    priceLamports: Number(o.priceLamports),
    nftMint: o.nftMint,
    paymentSig: o.paymentSig,
    transferSig: o.transferSig,
    failReason: o.failReason,
    createdAt: o.createdAt,
  };
}

/**
 * Fulfillment = transfer ONE existing NFT to the buyer (spec §6.3 step 4).
 * Runs under the per-event lock; re-validates that the reserved asset is
 * still in the seller wallet and re-picks if it drifted. Idempotent: safe to
 * retry after a transfer failure — payment is never double-required and an
 * asset is never double-sent.
 */
async function fulfillOrder(event: Event, order: Order): Promise<Order> {
  return withLock(`event:${event.id}`, async () => {
    const fresh = await db.order.findUniqueOrThrow({ where: { id: order.id } });
    if (fresh.status === "fulfilled") return fresh;
    if (fresh.status !== "paid") {
      throw conflict("not_paid", `Order is ${fresh.status}, expected paid`);
    }

    const seller = sellerWalletFor(event);
    let asset = fresh.nftMint ? await getAssetInfo(fresh.nftMint) : null;
    if (!asset || asset.owner !== seller) {
      // Reserved asset left the treasury out-of-band — pick another.
      const inv = await getInventory(event);
      asset = inv.available[0] ?? null;
      if (!asset) {
        await db.order.update({
          where: { id: fresh.id },
          data: { status: "refund_due", failReason: "sold_out_after_payment", closedAt: new Date() },
        });
        throw conflict(
          "sold_out_after_payment",
          "Inventory ran out after payment — the host must refund this order",
        );
      }
      await db.order.update({ where: { id: fresh.id }, data: { nftMint: asset.id } });
    }

    let transferSig: string;
    try {
      transferSig = await transferFromTreasury(asset, fresh.buyerWallet);
    } catch (e) {
      const reason = e instanceof Error ? e.message : "transfer_failed";
      await db.order.update({ where: { id: fresh.id }, data: { failReason: reason } });
      if (e instanceof AppError) throw e;
      throw new AppError(
        502,
        "transfer_failed",
        "Payment received but the NFT transfer failed — retry confirm to attempt delivery again",
      );
    }

    const [updated] = await db.$transaction([
      db.order.update({
        where: { id: fresh.id },
        data: { status: "fulfilled", transferSig, failReason: null, closedAt: new Date() },
      }),
      db.ticket.create({
        data: { eventId: event.id, wallet: fresh.buyerWallet, nftMint: asset.id },
      }),
    ]);
    return updated;
  });
}

export async function orderRoutes(app: FastifyInstance): Promise<void> {
  /** Reserve one unsold NFT and open an order (spec §6.3 step 2–3). */
  app.post("/events/:id/orders", { preHandler: requireAuth }, async (req, reply) => {
    const { id } = req.params as { id: string };
    const buyer = walletOf(req);
    const event = await db.event.findUnique({ where: { id } });
    if (!event || event.status !== "published") throw notFound("Event not found");
    if (event.sellMode !== "treasury") {
      throw new AppError(
        501,
        "host_signed_not_implemented",
        "host_signed sales are not in the MVP — this event's host must sell via the treasury",
      );
    }

    const isFree = event.priceLamports === 0n;
    if (isFree) {
      const existing = await db.order.count({
        where: { eventId: id, buyerWallet: buyer, status: { in: ["pending", "paid", "fulfilled"] } },
      });
      const held = await db.ticket.count({ where: { eventId: id, wallet: buyer } });
      if (existing > 0 || held > 0) {
        throw conflict("already_claimed", "Free events are limited to one ticket per wallet");
      }
    }

    const order = await withLock(`event:${event.id}`, async () => {
      const inv = await getInventory(event);
      const pick = inv.available[0];
      if (!pick) throw conflict("sold_out", "No tickets remaining");
      return db.order.create({
        data: {
          eventId: event.id,
          buyerWallet: buyer,
          status: isFree ? "paid" : "pending", // free ticket needs no payment step
          priceLamports: event.priceLamports,
          nftMint: pick.id,
        },
      });
    });

    if (isFree) {
      const fulfilled = await fulfillOrder(event, order);
      reply.code(201);
      return { order: orderJson(fulfilled), payment: null };
    }

    reply.code(201);
    return {
      order: orderJson(order),
      payment: {
        payTo: event.payoutWallet,
        lamports: Number(event.priceLamports),
        memo: order.id,
      },
    };
  });

  /**
   * Confirm payment → fulfill. Fully idempotent: re-calling with the same
   * order re-verifies at most once and retries a failed transfer (spec §6.3
   * atomicity caveat).
   */
  app.post("/orders/:id/confirm", { preHandler: requireAuth }, async (req) => {
    const { id } = req.params as { id: string };
    const { signature } = (req.body ?? {}) as { signature?: string };
    const order = await db.order.findUnique({ where: { id }, include: { event: true } });
    if (!order) throw notFound("Order not found");
    if (order.buyerWallet !== walletOf(req)) throw forbidden("Not your order");

    if (order.status === "fulfilled") return { order: orderJson(order) };
    if (order.status === "failed" || order.status === "refund_due") {
      throw conflict("order_closed", `Order is ${order.status}`);
    }

    if (order.status === "pending") {
      if (!signature) throw badRequest("bad_request", "signature is required");
      await verifyPayment({
        signature,
        orderId: order.id,
        buyerWallet: order.buyerWallet,
        payoutWallet: order.event.payoutWallet,
        minLamports: order.priceLamports,
      });
      try {
        await db.order.update({
          where: { id: order.id },
          data: { status: "paid", paymentSig: signature },
        });
      } catch {
        throw conflict("signature_reused", "This payment signature already paid another order");
      }
    }

    const fulfilled = await fulfillOrder(order.event, { ...order, status: "paid" });
    return { order: orderJson(fulfilled) };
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
