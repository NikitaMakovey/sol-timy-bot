import type { Event } from "@prisma/client";
import { db } from "../db.js";
import { listAssetsOwnedBy, type AssetInfo } from "./assets.js";

/**
 * Inventory is DERIVED, never stored (spec §5): the unsold supply is whatever
 * collection assets the event's Sale PDA (the Core owner of deposited assets)
 * holds right now, minus assets reserved by pending orders. Sold = Ticket rows.
 */

export const RESERVATION_TTL_MS = 15 * 60 * 1000;

/** Fail pending orders whose payment window lapsed, releasing their reserved NFT. */
async function expireStaleOrders(eventId: string): Promise<void> {
  await db.order.updateMany({
    where: {
      eventId,
      status: "pending",
      createdAt: { lt: new Date(Date.now() - RESERVATION_TTL_MS) },
    },
    data: { status: "failed", failReason: "reservation_expired", closedAt: new Date() },
  });
}

export interface Inventory {
  /** sellable right now (on-chain holdings minus active reservations) */
  available: AssetInfo[];
  reservedMints: string[];
  soldCount: number;
}

export async function getInventory(event: Event): Promise<Inventory> {
  await expireStaleOrders(event.id);
  const [held, activeOrders, soldCount] = await Promise.all([
    listAssetsOwnedBy(event.escrowSale, event.collectionAddress),
    db.order.findMany({
      where: { eventId: event.id, status: "pending", nftMint: { not: null } },
      select: { nftMint: true },
    }),
    db.ticket.count({ where: { eventId: event.id } }),
  ]);
  const reserved = new Set(activeOrders.map((o) => o.nftMint as string));
  const ticketed = new Set(
    (
      await db.ticket.findMany({ where: { eventId: event.id }, select: { nftMint: true } })
    ).map((t) => t.nftMint),
  );
  const available = held.filter((a) => !reserved.has(a.id) && !ticketed.has(a.id));
  return { available, reservedMints: [...reserved], soldCount };
}
