import type { FastifyInstance } from "fastify";
import { db } from "../db.js";
import { requireAuth, walletOf } from "../plugins/auth.js";
import { badRequest, forbidden, notFound } from "../lib/errors.js";
import { verifyQr } from "../lib/checkin.js";
import { getAssetInfo } from "../lib/assets.js";
import { publicUser } from "../lib/serialize.js";

/**
 * Door scanner endpoint (spec §7). Every scan re-checks, in order:
 * signatures + freshness → live on-chain ownership → single-use flag in DB.
 * Response `status` drives the scanner UI:
 *   admitted | already_checked_in | not_holder | expired | invalid
 */
export async function checkinRoutes(app: FastifyInstance): Promise<void> {
  app.post("/events/:id/checkin", { preHandler: requireAuth }, async (req) => {
    const { id } = req.params as { id: string };
    const { qr } = (req.body ?? {}) as { qr?: string };
    if (!qr) throw badRequest("bad_request", "qr is required");

    const event = await db.event.findUnique({ where: { id } });
    if (!event) throw notFound("Event not found");
    if (event.hostWallet !== walletOf(req)) {
      throw forbidden("Only the event host can run check-in");
    }

    const parsed = verifyQr(qr, event.id);
    if (parsed.status === "expired") {
      return { status: "expired", message: "QR expired — ask the attendee to refresh it" };
    }
    if (parsed.status === "invalid") {
      return { status: "invalid", message: parsed.reason };
    }
    const { wallet, nftMint } = parsed.payload;

    // Live chain check: the wallet must hold this exact asset, and the asset
    // must belong to the event's collection (spec §7 step 3).
    const asset = await getAssetInfo(nftMint);
    if (!asset || asset.collection !== event.collectionAddress || asset.owner !== wallet) {
      return {
        status: "not_holder",
        message: "Wallet does not currently hold a ticket NFT from this event's collection",
      };
    }

    const attendeeUser =
      (await db.user.findUnique({ where: { wallet } })) ??
      (await db.user.create({ data: { wallet } })); // ticket may have been acquired outside the app

    const existing = await db.ticket.findUnique({ where: { nftMint } });
    if (existing && existing.eventId !== event.id) {
      return { status: "invalid", message: "Ticket belongs to a different event" };
    }
    if (existing?.checkedInAt) {
      return {
        status: "already_checked_in",
        message: `Already admitted at ${existing.checkedInAt.toISOString()}`,
        attendee: publicUser(attendeeUser),
        checkedInAt: existing.checkedInAt,
      };
    }

    const now = new Date();
    const ticket = existing
      ? await db.ticket.update({
          where: { nftMint },
          // wallet refreshed to the current on-chain owner — tickets stay transferable (spec §8)
          data: { wallet, checkedInAt: now, checkedInBy: walletOf(req) },
        })
      : await db.ticket.create({
          data: {
            eventId: event.id,
            wallet,
            nftMint,
            checkedInAt: now,
            checkedInBy: walletOf(req),
          },
        });

    return {
      status: "admitted",
      attendee: publicUser(attendeeUser),
      ticket: { nftMint: ticket.nftMint, checkedInAt: ticket.checkedInAt },
    };
  });

  app.get("/events/:id/checkins", { preHandler: requireAuth }, async (req) => {
    const { id } = req.params as { id: string };
    const event = await db.event.findUnique({ where: { id } });
    if (!event) throw notFound("Event not found");
    if (event.hostWallet !== walletOf(req)) throw forbidden("Host only");
    const tickets = await db.ticket.findMany({
      where: { eventId: id, checkedInAt: { not: null } },
      include: { holder: true },
      orderBy: { checkedInAt: "desc" },
    });
    return {
      checkins: tickets.map((t) => ({
        nftMint: t.nftMint,
        checkedInAt: t.checkedInAt,
        attendee: publicUser(t.holder),
      })),
    };
  });
}
