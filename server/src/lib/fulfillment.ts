import type { Event, Order, Ticket } from "@prisma/client";
import { db } from "../db.js";
import { withLock } from "./locks.js";

/**
 * Applies an escrow purchase observed on chain. Shared by the client-driven
 * `/orders/:id/confirm` and the indexer-driven `/internal/chain-events`
 * webhook; both may race on the same order and either may be retried, so it
 * is idempotent: no double ticket, no double-close.
 */

export type ApplyOutcome = "applied" | `ignored:${string}`;

/**
 * Escrow `buy` observed on chain (`TicketPurchased`). The tx is atomic —
 * payment and delivery already happened — so the chain is the truth: the
 * Ticket is upserted for the buyer even if no matching order exists (e.g.
 * the buyer called the program directly), and a matching order is closed
 * as fulfilled regardless of its local state (a lapsed or cancelled
 * reservation included).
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
        if (order.buySig === p.signature) return { outcome: "applied" as const, order, ticket };
        return { outcome: "ignored:order_already_fulfilled" as const, order, ticket };
      }
      order = await tx.order.update({
        where: { id: order.id },
        data: {
          status: "fulfilled",
          nftMint: p.asset,
          buySig: p.signature,
          failReason: null,
          closedAt: new Date(),
        },
      });
      return { outcome: "applied" as const, order, ticket };
    }),
  );
}
