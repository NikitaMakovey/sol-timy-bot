import type { Event, User } from "@prisma/client";

export function publicUser(u: User | null | undefined) {
  if (!u) return null;
  return { wallet: u.wallet, displayName: u.displayName, avatarUrl: u.avatarUrl };
}

/**
 * Public teaser (spec §6.5): name, day, duration, banner, price, collection.
 * Exact start TIME, precise address, and coordinates are holder-gated and
 * intentionally absent here.
 */
export function teaserEvent(e: Event & { host?: User }) {
  return {
    id: e.id,
    title: e.title,
    description: e.description,
    bannerUrl: e.bannerUrl,
    startDay: e.startAt.toISOString().slice(0, 10),
    durationMinutes: e.durationMinutes,
    locationName: e.locationName,
    priceLamports: Number(e.priceLamports),
    collectionAddress: e.collectionAddress,
    collectionName: e.collectionName,
    sellMode: e.sellMode,
    escrowSale: e.escrowSale,
    status: e.status,
    hostWallet: e.hostWallet,
    host: publicUser(e.host),
    createdAt: e.createdAt,
  };
}

/** Holder/host-only detail layer (spec §6.5 step 4). */
export function gatedEvent(e: Event) {
  return {
    startAt: e.startAt,
    locationAddress: e.locationAddress,
    lat: e.lat,
    lng: e.lng,
  };
}
