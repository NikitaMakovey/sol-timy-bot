import type { Event } from "@prisma/client";
import { db } from "../db.js";
import { treasury } from "./solana.js";
import { listAssetsOwnedBy, type AssetInfo } from "./assets.js";
import { AppError } from "./errors.js";

/**
 * Inventory is DERIVED, never stored (spec §5): the unsold supply is whatever
 * collection assets the seller wallet holds right now, minus assets reserved
 * by in-flight orders. Sold = Ticket rows (assets already transferred out).
 */

export const RESERVATION_TTL_MS = 15 * 60 * 1000;

/**
 * Wallet whose holdings ARE the inventory: the treasury key (treasury mode)
 * or the Sale PDA, which is the Core owner of deposited assets (escrow mode).
 */
export function sellerWalletFor(event: Event): string {
  if (event.sellMode === "treasury") {
    if (!treasury) {
      throw new AppError(503, "treasury_unavailable", "Treasury key not configured on server");
    }
    return treasury.publicKey.toBase58();
  }
  if (event.sellMode === "escrow") {
    if (!event.escrowSale) {
      throw new AppError(409, "sale_not_configured", "Escrow event has no Sale PDA");
    }
    return event.escrowSale;
  }
  throw new AppError(
    409,
    "sell_mode_unsupported",
    `Sell mode "${event.sellMode}" is not supported — recreate the event with sellMode "escrow"`,
  );
}

/** Fail pending orders whose payment window lapsed, releasing their reserved NFT. */
export async function expireStaleOrders(eventId: string): Promise<void> {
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
  const seller = sellerWalletFor(event);
  const [held, activeOrders, soldCount] = await Promise.all([
    listAssetsOwnedBy(seller, event.collectionAddress),
    db.order.findMany({
      where: { eventId: event.id, status: { in: ["pending", "paid"] }, nftMint: { not: null } },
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
  const available = held.filter(
    (a) => !reserved.has(a.id) && !ticketed.has(a.id) && !a.compressed && !a.programmable,
  );
  return { available, reservedMints: [...reserved], soldCount };
}
