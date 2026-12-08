import { Prisma, type Event, type Order, type Ticket } from "@prisma/client";
import { db } from "../db.js";
import type { Services } from "../services.js";
import { AppError, conflict } from "./errors.js";
import { getInventory, sellerWalletFor } from "./inventory.js";
import { getAssetInfo } from "./assets.js";
import { withLock } from "./locks.js";

/**
 * Order state transitions shared by the client-driven `/orders/:id/confirm`
 * and the indexer-driven `/internal/chain-events` webhook. Every function is
 * idempotent: both paths may race on the same order and either may be
 * retried, without double-marking, double-sending an asset or double-ticketing.
 */

const EXPIRED = "reservation_expired";

function isUniqueViolation(e: unknown): boolean {
  return e instanceof Prisma.PrismaClientKnownRequestError && e.code === "P2002";
}

/** Test seam: runs between `markOrderPaid`'s read and its guarded write. */
export const markOrderPaidHooks: { beforeUpdate: ((orderId: string, attempt: number) => Promise<void>) | null } = {
  beforeUpdate: null,
};

const MARK_PAID_ATTEMPTS = 3;

/**
 * pending → paid (or revive an order whose reservation lapsed before the
 * payment landed: money arrived, so we owe a ticket or a refund). A revived
 * order drops its old reservation — that asset may already be re-reserved —
 * and `fulfillOrder` picks a fresh one. Optimistic: the UPDATE is guarded by
 * the state we observed, so concurrent callers cannot both win. If the state
 * moved underneath us (e.g. `expireStaleOrders` flipped pending → expired),
 * we re-read and re-decide instead of failing: only a *different* recorded
 * payment signature is a real conflict.
 */
export async function markOrderPaid(orderId: string, signature: string): Promise<Order> {
  for (let attempt = 1; attempt <= MARK_PAID_ATTEMPTS; attempt++) {
    const order = await db.order.findUniqueOrThrow({ where: { id: orderId } });
    if (order.paymentSig === signature && ["paid", "fulfilled", "refund_due"].includes(order.status)) {
      return order; // already applied by the other path
    }
    if (order.paymentSig !== null && order.paymentSig !== signature) {
      throw conflict("order_already_paid", "Order was paid by a different transaction");
    }
    const revive = order.status === "failed" && order.failReason === EXPIRED;
    if (order.status !== "pending" && !revive) {
      throw conflict("order_closed", `Order is ${order.status}, cannot accept a payment`);
    }
    if (markOrderPaidHooks.beforeUpdate) await markOrderPaidHooks.beforeUpdate(orderId, attempt);
    try {
      const { count } = await db.order.updateMany({
        where: { id: orderId, status: order.status, failReason: order.failReason, paymentSig: null },
        data: {
          status: "paid",
          paymentSig: signature,
          ...(revive ? { nftMint: null, failReason: null, closedAt: null } : {}),
        },
      });
      if (count === 1) return db.order.findUniqueOrThrow({ where: { id: orderId } });
    } catch (e) {
      if (isUniqueViolation(e)) {
        throw conflict("signature_reused", "This payment signature already paid another order");
      }
      throw e;
    }
    // Lost a race: loop and re-evaluate the fresh state.
  }
  // Still contended after retries: transient, so the webhook is redelivered.
  throw new AppError(503, "order_contended", "Order state kept changing; retry");
}

/**
 * Treasury fulfillment = transfer ONE existing NFT to the buyer (spec §6.3
 * step 4). Runs under the per-event lock; re-validates that the reserved
 * asset is still in the seller wallet and re-picks if it drifted. Safe to
 * retry after a transfer failure — an asset is never double-sent.
 */
export async function fulfillOrder(services: Services, event: Event, orderId: string): Promise<Order> {
  return withLock(`event:${event.id}`, async () => {
    const fresh = await db.order.findUniqueOrThrow({ where: { id: orderId } });
    if (fresh.status === "fulfilled") return fresh;
    if (fresh.status !== "paid") {
      throw conflict("not_paid", `Order is ${fresh.status}, expected paid`);
    }

    const seller = sellerWalletFor(event);
    let asset = fresh.nftMint ? await getAssetInfo(fresh.nftMint) : null;
    if (!asset || asset.owner !== seller) {
      // Reserved asset left the treasury out-of-band (or was released) — pick another.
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
      transferSig = await services.transferFromTreasury(asset, fresh.buyerWallet);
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
      db.ticket.upsert({
        where: { nftMint: asset.id },
        create: { eventId: event.id, wallet: fresh.buyerWallet, nftMint: asset.id },
        update: { eventId: event.id, wallet: fresh.buyerWallet, acquiredAt: new Date() },
      }),
    ]);
    return updated;
  });
}

export type ApplyOutcome = "applied" | `ignored:${string}`;

/**
 * Indexer-reported memo payment (treasury mode). Validates the chain facts
 * against the order exactly like `verifyPayment` does for `/confirm`
 * (memo order id, payer == buyer, payTo == payout wallet, lamports >= price),
 * then marks paid and fulfills. Facts that can never match return
 * `ignored:<reason>` (permanent, logged for manual refund); transient
 * failures throw so the indexer redelivers.
 */
export async function applyTreasuryPayment(
  services: Services,
  p: { orderId: string; payer: string; payTo: string; lamports: bigint; signature: string },
): Promise<{ outcome: ApplyOutcome; order: Order | null }> {
  const order = await db.order.findUnique({ where: { id: p.orderId }, include: { event: true } });
  if (!order) return { outcome: "ignored:unknown_order", order: null };
  const { event } = order;
  if (event.sellMode !== "treasury") return { outcome: "ignored:not_treasury_order", order };
  if (p.payer !== order.buyerWallet) return { outcome: "ignored:wrong_payer", order };
  if (p.payTo !== event.payoutWallet) return { outcome: "ignored:wrong_payee", order };
  if (p.lamports < order.priceLamports) return { outcome: "ignored:underpaid", order };

  if (order.paymentSig && order.paymentSig !== p.signature) {
    // A second payment for an already-paid order: money moved twice.
    console.warn(
      `[payments] order ${order.id} already paid by ${order.paymentSig}; extra payment ${p.signature} needs a manual refund`,
    );
    return { outcome: "ignored:order_already_paid", order };
  }

  await markOrderPaid(order.id, p.signature);
  const fulfilled = await fulfillOrder(services, event, order.id);
  return { outcome: "applied", order: fulfilled };
}

/**
 * Escrow `buy` observed on chain (`TicketPurchased`). The tx is atomic —
 * payment and delivery already happened — so the chain is the truth: the
 * Ticket is upserted for the buyer even if no matching order exists (e.g.
 * the buyer called the program directly), and a matching order is closed
 * as fulfilled regardless of its local state (a lapsed reservation included).
 */
export async function applyEscrowPurchase(
  event: Event,
  p: { orderId: string | null; asset: string; buyer: string; signature: string },
): Promise<{ outcome: ApplyOutcome; order: Order | null; ticket: Ticket }> {
  return withLock(`event:${event.id}`, () =>
    db.$transaction(async (tx) => {
      await tx.user.upsert({ where: { wallet: p.buyer }, create: { wallet: p.buyer }, update: {} });

      const existing = await tx.ticket.findUnique({ where: { nftMint: p.asset } });
      const ticket =
        existing && existing.wallet === p.buyer && existing.eventId === event.id
          ? existing
          : await tx.ticket.upsert({
              where: { nftMint: p.asset },
              create: { eventId: event.id, wallet: p.buyer, nftMint: p.asset },
              // Re-sale of a withdrawn+re-deposited asset: new holder. The
              // check-in flag stays — tickets are single-use per NFT.
              update: { eventId: event.id, wallet: p.buyer, acquiredAt: new Date() },
            });

      let order: Order | null = p.orderId ? await tx.order.findUnique({ where: { id: p.orderId } }) : null;
      if (!order || order.eventId !== event.id || order.buyerWallet !== p.buyer) {
        return { outcome: "ignored:no_matching_order" as const, order: null, ticket };
      }
      if (order.status === "fulfilled") {
        if (order.paymentSig === p.signature) return { outcome: "applied" as const, order, ticket };
        return { outcome: "ignored:order_already_fulfilled" as const, order, ticket };
      }
      const sigOwner = await tx.order.findUnique({ where: { paymentSig: p.signature } });
      order = await tx.order.update({
        where: { id: order.id },
        data: {
          status: "fulfilled",
          nftMint: p.asset,
          paymentSig: sigOwner && sigOwner.id !== order.id ? order.paymentSig : p.signature,
          transferSig: p.signature,
          failReason: null,
          closedAt: new Date(),
        },
      });
      return { outcome: "applied" as const, order, ticket };
    }),
  );
}
