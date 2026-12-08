import { randomUUID } from "node:crypto";
import type { FastifyInstance } from "fastify";
import { PublicKey } from "@solana/web3.js";
import { db } from "../db.js";
import { optionalAuth, requireAuth, walletOf, walletOrNull } from "../plugins/auth.js";
import { AppError, badRequest, conflict, forbidden, notFound } from "../lib/errors.js";
import { gatedEvent, publicUser, teaserEvent } from "../lib/serialize.js";
import { holdsCollectionAsset } from "../lib/assets.js";
import { getInventory } from "../lib/inventory.js";
import { registerWatch } from "../lib/indexer.js";
import { deriveSalePda, escrowProgramId, eventIdHex } from "../lib/escrow.js";
import type { Services } from "../services.js";

/** Static escrow parameters for an event (what the host needs for `create_sale`). */
function escrowInfo(e: { id: string; escrowSale: string; payoutWallet: string; collectionAddress: string; priceLamports: bigint }) {
  return {
    programId: escrowProgramId.toBase58(),
    sale: e.escrowSale,
    eventIdHex: eventIdHex(e.id),
    payout: e.payoutWallet,
    collection: e.collectionAddress,
    priceLamports: Number(e.priceLamports),
  };
}

/**
 * Best-effort, non-blocking: the indexer should watch this event's Sale PDA
 * and snapshot its collection (the escrow program itself is always watched).
 */
function watchEventAddresses(e: { collectionAddress: string; escrowSale: string }) {
  void registerWatch({ addresses: [e.escrowSale], collections: [e.collectionAddress] });
}

/** Is the Sale created on chain yet? `null` = could not tell (RPC down). */
async function saleState(services: Services, sale: string) {
  try {
    const acc = await services.fetchSaleAccount(new PublicKey(sale));
    if (!acc) return { initialized: false as const };
    return {
      initialized: true as const,
      host: acc.host,
      payout: acc.payout,
      collection: acc.collection,
      priceLamports: Number(acc.priceLamports),
      maxPerWallet: acc.maxPerWallet,
      listed: acc.listed,
      sold: acc.sold,
      withdrawn: acc.withdrawn,
      paused: acc.paused,
    };
  } catch {
    return null;
  }
}

function assertPubkey(v: unknown, field: string): string {
  if (typeof v !== "string") throw badRequest("bad_field", `${field} is required`);
  try {
    return new PublicKey(v).toBase58();
  } catch {
    throw badRequest("bad_field", `${field} is not a valid Solana address`);
  }
}

function assertStr(v: unknown, field: string, min: number, max: number): string {
  if (typeof v !== "string" || v.trim().length < min) {
    throw badRequest("bad_field", `${field} is required`);
  }
  if (v.trim().length > max) throw badRequest("bad_field", `${field} is longer than ${max} chars`);
  return v.trim();
}

function assertInt(v: unknown, field: string, min: number, max: number): number {
  const n = typeof v === "string" ? Number(v) : (v as number);
  if (!Number.isFinite(n) || !Number.isInteger(n) || n < min || n > max) {
    throw badRequest("bad_field", `${field} must be an integer between ${min} and ${max}`);
  }
  return n;
}

export async function eventRoutes(app: FastifyInstance): Promise<void> {
  // Public discovery feed — teasers only.
  app.get("/events", async (req) => {
    const { q } = req.query as { q?: string };
    const events = await db.event.findMany({
      where: {
        status: "published",
        ...(q ? { title: { contains: q } } : {}),
      },
      include: { host: true },
      orderBy: { startAt: "asc" },
    });
    return { events: events.map(teaserEvent) };
  });

  app.get("/events/mine", { preHandler: requireAuth }, async (req) => {
    const events = await db.event.findMany({
      where: { hostWallet: walletOf(req) },
      include: { host: true, _count: { select: { tickets: true, orders: true } } },
      orderBy: { startAt: "asc" },
    });
    return {
      events: events.map((e) => ({
        ...teaserEvent(e),
        soldCount: e._count.tickets,
        orderCount: e._count.orders,
      })),
    };
  });

  /**
   * Create an event by LINKING an existing Metaplex Core collection whose
   * update authority is the host (spec §6.2; required by `create_sale`).
   * Nothing is minted. The Sale PDA is derived from host + Event.id and
   * returned so the host can sign `timy_escrow::create_sale`; order creation
   * answers 409 sale_not_initialized until that account exists.
   */
  app.post("/events", { preHandler: requireAuth }, async (req) => {
    const b = (req.body ?? {}) as Record<string, unknown>;
    const host = walletOf(req);

    const status = b.status === "draft" ? "draft" : "published";
    const startAt = new Date(String(b.startAt ?? ""));
    if (Number.isNaN(startAt.getTime())) throw badRequest("bad_field", "startAt must be an ISO date");

    const priceLamports = BigInt(assertInt(b.priceLamports ?? 0, "priceLamports", 0, 9e15));
    const collectionAddress = assertPubkey(b.collectionAddress, "collectionAddress");
    const payoutWallet = assertPubkey(b.payoutWallet ?? host, "payoutWallet");

    // --- collection verification (spec §6.2 step 2) ---
    const info = await app.services.getCollectionInfo(collectionAddress);
    if (info.updateAuthority !== host) {
      throw badRequest(
        "collection_not_controlled",
        "Escrow sales need a Metaplex Core collection whose update authority is your wallet",
      );
    }

    // Pre-generated so the Sale PDA (seeded by sha256(id)) is known at insert.
    const id = randomUUID();
    const event = await db.event.create({
      data: {
        id,
        hostWallet: host,
        title: assertStr(b.title, "title", 1, 120),
        description: assertStr(b.description ?? "", "description", 0, 5000),
        bannerUrl: typeof b.bannerUrl === "string" && b.bannerUrl ? b.bannerUrl : null,
        startAt,
        durationMinutes: assertInt(b.durationMinutes, "durationMinutes", 15, 7 * 24 * 60),
        locationName: assertStr(b.locationName, "locationName", 1, 120),
        locationAddress: assertStr(b.locationAddress, "locationAddress", 1, 300),
        lat: typeof b.lat === "number" ? b.lat : null,
        lng: typeof b.lng === "number" ? b.lng : null,
        priceLamports,
        payoutWallet,
        collectionAddress,
        collectionName: info.name,
        escrowSale: deriveSalePda(new PublicKey(host), id)[0].toBase58(),
        status,
      },
      include: { host: true },
    });
    watchEventAddresses(event);

    return { event: teaserEvent(event), collection: info, escrow: escrowInfo(event) };
  });

  app.patch("/events/:id", { preHandler: requireAuth }, async (req) => {
    const { id } = req.params as { id: string };
    const existing = await db.event.findUnique({ where: { id } });
    if (!existing) throw notFound("Event not found");
    if (existing.hostWallet !== walletOf(req)) throw forbidden("Only the host can edit");

    const b = (req.body ?? {}) as Record<string, unknown>;
    const data: Record<string, unknown> = {};
    if (b.title !== undefined) data.title = assertStr(b.title, "title", 1, 120);
    if (b.description !== undefined) data.description = assertStr(b.description, "description", 0, 5000);
    if (b.bannerUrl !== undefined) data.bannerUrl = b.bannerUrl ? String(b.bannerUrl) : null;
    if (b.startAt !== undefined) {
      const d = new Date(String(b.startAt));
      if (Number.isNaN(d.getTime())) throw badRequest("bad_field", "startAt must be an ISO date");
      data.startAt = d;
    }
    if (b.durationMinutes !== undefined)
      data.durationMinutes = assertInt(b.durationMinutes, "durationMinutes", 15, 7 * 24 * 60);
    if (b.locationName !== undefined) data.locationName = assertStr(b.locationName, "locationName", 1, 120);
    if (b.locationAddress !== undefined)
      data.locationAddress = assertStr(b.locationAddress, "locationAddress", 1, 300);
    if (b.lat !== undefined) data.lat = typeof b.lat === "number" ? b.lat : null;
    if (b.lng !== undefined) data.lng = typeof b.lng === "number" ? b.lng : null;
    if (b.priceLamports !== undefined) {
      const price = BigInt(assertInt(b.priceLamports, "priceLamports", 0, 9e15));
      if (price !== existing.priceLamports) {
        // Buyers pay Sale.price_lamports. The listing may only change to the
        // price already on chain (send update_sale first), so the price shown
        // can never silently differ from the price charged.
        let onChain: bigint | null;
        try {
          onChain = (await app.services.fetchSaleAccount(new PublicKey(existing.escrowSale)))?.priceLamports ?? null;
        } catch {
          throw new AppError(502, "chain_unavailable", "Could not read the on-chain sale");
        }
        if (onChain !== null && onChain !== price) {
          throw conflict(
            "price_not_on_chain",
            `The on-chain sale charges ${onChain} lamports; call update_sale first, then update the listing`,
          );
        }
      }
      data.priceLamports = price;
    }
    if (b.payoutWallet !== undefined) {
      const payout = assertPubkey(b.payoutWallet, "payoutWallet");
      if (payout !== existing.payoutWallet) {
        // Sale.payout is fixed at create_sale; update_sale cannot change it.
        throw badRequest("payout_immutable", "The payout wallet of an escrow sale is fixed on-chain");
      }
      data.payoutWallet = payout;
    }
    if (b.status !== undefined) {
      if (!["draft", "published", "ended"].includes(String(b.status)))
        throw badRequest("bad_field", "status must be draft | published | ended");
      data.status = b.status;
    }

    // The price buyers pay is Sale.price_lamports; order creation quotes it
    // and `buy` carries it as max_price_lamports.
    const event = await db.event.update({ where: { id }, data, include: { host: true } });
    watchEventAddresses(event);
    return { event: teaserEvent(event), escrow: escrowInfo(event) };
  });

  /**
   * Event detail with token-gating (spec §6.5): teaser for everyone; exact
   * time, precise location, participants and the viewer's tickets only for
   * the host or a wallet that holds a collection asset (live chain check).
   */
  app.get("/events/:id", { preHandler: optionalAuth }, async (req) => {
    const { id } = req.params as { id: string };
    const event = await db.event.findUnique({ where: { id }, include: { host: true } });
    if (!event) throw notFound("Event not found");

    const viewer = walletOrNull(req);
    const isHost = viewer === event.hostWallet;
    if (event.status === "draft" && !isHost) throw notFound("Event not found");

    let isHolder = false;
    if (viewer && !isHost) {
      try {
        isHolder = await holdsCollectionAsset(viewer, event.collectionAddress);
      } catch {
        isHolder = false; // chain hiccup → fall back to teaser, don't 500 the page
      }
    }

    let inventory: { remaining: number; sold: number; capacity: number } | null = null;
    try {
      const inv = await getInventory(event);
      inventory = {
        remaining: inv.available.length,
        sold: inv.soldCount,
        capacity: inv.available.length + inv.reservedMints.length + inv.soldCount,
      };
    } catch {
      inventory = null; // chain/indexer hiccup — teaser still renders
    }

    const unlocked = isHost || isHolder;
    let gated: Record<string, unknown> | null = null;
    if (unlocked) {
      const tickets = await db.ticket.findMany({
        where: { eventId: id },
        include: { holder: true },
        orderBy: { acquiredAt: "asc" },
      });
      gated = {
        ...gatedEvent(event),
        participants: tickets.map((t) => ({
          ...publicUser(t.holder),
          checkedIn: Boolean(t.checkedInAt),
        })),
      };
    }

    const myTickets = viewer
      ? await db.ticket.findMany({
          where: { eventId: id, wallet: viewer },
          select: { id: true, nftMint: true, checkedInAt: true },
        })
      : [];

    return {
      event: teaserEvent(event),
      inventory,
      viewer: { wallet: viewer, isHost, isHolder, myTickets },
      gated,
    };
  });

  /** Host dashboard: on-chain Sale state, orders, tickets (spec §6.2 step 4). */
  app.get("/events/:id/dashboard", { preHandler: requireAuth }, async (req) => {
    const { id } = req.params as { id: string };
    const event = await db.event.findUnique({ where: { id } });
    if (!event) throw notFound("Event not found");
    if (event.hostWallet !== walletOf(req)) throw forbidden("Host only");

    const [orders, tickets] = await Promise.all([
      db.order.findMany({
        where: { eventId: id },
        include: { buyer: true },
        orderBy: { createdAt: "desc" },
      }),
      db.ticket.findMany({ where: { eventId: id }, include: { holder: true } }),
    ]);

    return {
      escrow: { ...escrowInfo(event), onChain: await saleState(app.services, event.escrowSale) },
      soldCount: tickets.length,
      checkedInCount: tickets.filter((t) => t.checkedInAt).length,
      orders: orders.map((o) => ({
        id: o.id,
        status: o.status,
        priceLamports: Number(o.priceLamports),
        nftMint: o.nftMint,
        buySig: o.buySig,
        failReason: o.failReason,
        createdAt: o.createdAt,
        buyer: publicUser(o.buyer),
      })),
      tickets: tickets.map((t) => ({
        nftMint: t.nftMint,
        acquiredAt: t.acquiredAt,
        checkedInAt: t.checkedInAt,
        holder: publicUser(t.holder),
      })),
    };
  });
}
