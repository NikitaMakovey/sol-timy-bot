import { createHmac, timingSafeEqual } from "node:crypto";
import type { FastifyInstance, FastifyRequest } from "fastify";
import { Prisma } from "@prisma/client";
import { PublicKey } from "@solana/web3.js";
import { db } from "../db.js";
import { env } from "../env.js";
import { AppError, badRequest, unauthorized } from "../lib/errors.js";
import { applyEscrowPurchase } from "../lib/fulfillment.js";
import { eventIdHex } from "../lib/escrow.js";

/**
 * Indexer → server webhook (docs/ARCHITECTURE-rust.md §2 "Webhook → server").
 *
 *   POST /internal/chain-events
 *   x-timy-signature: hex(hmac_sha256(INDEXER_WEBHOOK_SECRET, raw_body))
 *
 * Delivery is at-least-once, so handling is idempotent by envelope `id`:
 *  - a `ProcessedChainEvent` row is written only AFTER the event was applied;
 *    a redelivery of a recorded id answers 200 `{ duplicate: true }`.
 *  - outcomes that can never succeed (unknown sale, no matching order, …) are
 *    recorded as `ignored:<reason>` and answered 200 — retrying is pointless.
 *  - transient failures (DB) answer 5xx and are NOT recorded, so the
 *    indexer's backoff retries them; the handlers below are idempotent.
 *  - a well-formed envelope of a kind this server does not handle is answered
 *    200 and recorded as `ignored:unsupported_kind` (forward compatible: the
 *    outbox stops redelivering it). Kinds handled: escrow_purchase, deposit,
 *    withdraw, reverted.
 *
 * `reverted` (a confirmed tx dropped by the cluster) never deletes anything:
 *  - original never received → tombstone row under the original's id
 *    (`ignored:reverted_before_delivery`), so the original is never applied;
 *  - an applied escrow purchase → order keeps its status,
 *    `failReason = chain_reverted:<originalId>` flags it for the host, the
 *    Ticket row stays (check-in re-verifies ownership on chain, so a stale row
 *    can never admit anyone) and an error is logged.
 */

export const SIGNATURE_HEADER = "x-timy-signature";

export const KINDS = ["escrow_purchase", "deposit", "withdraw", "reverted"] as const;
type ChainEventKind = (typeof KINDS)[number];

export interface ChainEventEnvelope {
  id: string;
  /** Any non-empty string; kinds outside `KINDS` are acknowledged and ignored. */
  kind: string;
  slot: number;
  signature: string;
  commitment: "confirmed" | "finalized";
  blockTime: number | null;
  data: Record<string, unknown>;
}

export function signWebhookBody(secret: string, rawBody: Buffer | string): string {
  return createHmac("sha256", secret).update(rawBody).digest("hex");
}

/** Constant-time check of `x-timy-signature` against the raw request bytes. */
export function verifyWebhookSignature(secret: string, rawBody: Buffer, header: unknown): boolean {
  if (typeof header !== "string" || !/^[0-9a-fA-F]{64}$/.test(header.trim())) return false;
  const expected = createHmac("sha256", secret).update(rawBody).digest();
  const given = Buffer.from(header.trim(), "hex");
  return given.length === expected.length && timingSafeEqual(given, expected);
}

function str(data: Record<string, unknown>, key: string): string {
  const v = data[key];
  if (typeof v !== "string" || v.length === 0) throw badRequest("bad_payload", `data.${key} must be a string`);
  return v;
}

function pubkey(data: Record<string, unknown>, key: string): string {
  const v = str(data, key);
  try {
    return new PublicKey(v).toBase58();
  } catch {
    throw badRequest("bad_payload", `data.${key} is not a valid address`);
  }
}

export function parseEnvelope(body: unknown): ChainEventEnvelope {
  if (!body || typeof body !== "object" || Array.isArray(body)) {
    throw badRequest("bad_payload", "body must be a JSON object");
  }
  const b = body as Record<string, unknown>;
  if (typeof b.id !== "string" || !b.id || b.id.length > 200) throw badRequest("bad_payload", "id is required");
  if (typeof b.kind !== "string" || !/^[a-z_]{1,64}$/.test(b.kind)) {
    throw badRequest("bad_payload", "kind must be a lowercase identifier");
  }
  if (typeof b.signature !== "string" || !b.signature) throw badRequest("bad_payload", "signature is required");
  if (typeof b.slot !== "number" || !Number.isInteger(b.slot) || b.slot < 0) {
    throw badRequest("bad_payload", "slot must be a non-negative integer");
  }
  if (b.commitment !== "confirmed" && b.commitment !== "finalized") {
    throw badRequest("bad_payload", "commitment must be confirmed | finalized");
  }
  if (!b.data || typeof b.data !== "object" || Array.isArray(b.data)) {
    throw badRequest("bad_payload", "data must be an object");
  }
  return {
    id: b.id,
    kind: b.kind,
    slot: b.slot,
    signature: b.signature,
    commitment: b.commitment,
    blockTime: typeof b.blockTime === "number" ? b.blockTime : null,
    data: b.data as Record<string, unknown>,
  };
}

interface Handled {
  outcome: string;
  orderId: string | null;
}

async function handleEscrowPurchase(ev: ChainEventEnvelope): Promise<Handled> {
  const sale = pubkey(ev.data, "sale");
  const asset = pubkey(ev.data, "asset");
  const buyer = pubkey(ev.data, "buyer");
  const eventIdHexV = str(ev.data, "eventIdHex").toLowerCase();
  const orderId = typeof ev.data.orderId === "string" && ev.data.orderId ? ev.data.orderId : null;

  const event = await db.event.findUnique({ where: { escrowSale: sale } });
  if (!event) return { outcome: "ignored:unknown_sale", orderId };
  if (eventIdHex(event.id) !== eventIdHexV) return { outcome: "ignored:event_id_mismatch", orderId };

  const result = await applyEscrowPurchase(event, { orderId, asset, buyer, signature: ev.signature });
  return { outcome: result.outcome, orderId: result.order?.id ?? orderId };
}

async function handleReverted(ev: ChainEventEnvelope, log: FastifyRequest["log"]): Promise<Handled> {
  const originalId = str(ev.data, "originalId");
  const original = await db.processedChainEvent.findUnique({ where: { id: originalId } });
  if (!original) {
    // The original was never applied here. Store a tombstone under its id so
    // a late (or concurrent, still-retrying) delivery of it is a duplicate
    // and can never apply a purchase that no longer exists on chain.
    try {
      await db.processedChainEvent.create({
        data: {
          id: originalId,
          kind: "unknown",
          signature: ev.signature,
          orderId: null,
          outcome: "ignored:reverted_before_delivery",
          revertedAt: new Date(),
        },
      });
    } catch (e) {
      if (!(e instanceof Prisma.PrismaClientKnownRequestError && e.code === "P2002")) throw e;
      // The original landed concurrently: it is recorded now, so redeliver
      // this `reverted` and handle it against the real row.
      throw new AppError(503, "retry", "original event recorded concurrently; retry");
    }
    return { outcome: "ignored:unknown_original", orderId: null };
  }
  if (!original.revertedAt) {
    await db.processedChainEvent.update({ where: { id: originalId }, data: { revertedAt: new Date() } });
  }
  if (!original.orderId || original.outcome !== "applied") {
    return { outcome: "applied", orderId: original.orderId };
  }

  const order = await db.order.findUnique({ where: { id: original.orderId } });
  if (!order || order.buySig !== original.signature) {
    return { outcome: "applied", orderId: original.orderId };
  }
  await db.order.update({
    where: { id: order.id },
    data: { failReason: `chain_reverted:${originalId}` },
  });
  log.error(
    { orderId: order.id, originalId, kind: original.kind, status: order.status },
    "chain event reverted after delivery — order flagged for host review, ticket kept",
  );
  return { outcome: "applied", orderId: order.id };
}

function isHandledKind(kind: string): kind is ChainEventKind {
  return (KINDS as readonly string[]).includes(kind);
}

async function dispatch(ev: ChainEventEnvelope, req: FastifyRequest): Promise<Handled> {
  if (!isHandledKind(ev.kind)) {
    req.log.warn({ id: ev.id, kind: ev.kind }, "unsupported chain event kind — acknowledged and ignored");
    return { outcome: "ignored:unsupported_kind", orderId: null };
  }
  switch (ev.kind) {
    case "escrow_purchase":
      return handleEscrowPurchase(ev);
    case "deposit":
    case "withdraw":
      // Inventory is derived from chain ownership; nothing to persist.
      req.log.info({ kind: ev.kind, sale: ev.data.sale, asset: ev.data.asset }, "escrow inventory change");
      return { outcome: "recorded", orderId: null };
    case "reverted":
      return handleReverted(ev, req.log);
  }
}

export async function internalRoutes(app: FastifyInstance): Promise<void> {
  // Encapsulated: only routes in this plugin get the raw-bytes JSON parser,
  // because the HMAC must be computed over the exact bytes the indexer sent.
  app.addContentTypeParser("application/json", { parseAs: "buffer", bodyLimit: 256 * 1024 }, (_req, body, done) =>
    done(null, body),
  );

  app.post("/internal/chain-events", async (req, reply) => {
    const secret = env.indexerWebhookSecret;
    if (!secret) throw new AppError(503, "webhook_disabled", "INDEXER_WEBHOOK_SECRET is not configured");

    const raw = Buffer.isBuffer(req.body) ? req.body : Buffer.alloc(0);
    if (!verifyWebhookSignature(secret, raw, req.headers[SIGNATURE_HEADER])) {
      throw unauthorized("Invalid webhook signature");
    }

    let parsed: unknown;
    try {
      parsed = JSON.parse(raw.toString("utf8"));
    } catch {
      throw badRequest("bad_payload", "body is not valid JSON");
    }
    const ev = parseEnvelope(parsed);

    const seen = await db.processedChainEvent.findUnique({ where: { id: ev.id } });
    if (seen) return { ok: true, duplicate: true, outcome: seen.outcome };

    let handled: Handled;
    try {
      handled = await dispatch(ev, req);
    } catch (e) {
      // 4xx = the facts can never be applied: record so redeliveries stop. 5xx = retry.
      if (e instanceof AppError && e.statusCode < 500 && e.code !== "bad_payload") {
        handled = {
          outcome: `ignored:${e.code}`,
          orderId: typeof ev.data.orderId === "string" ? ev.data.orderId : null,
        };
      } else {
        throw e;
      }
    }

    if (handled.outcome.startsWith("ignored:")) {
      req.log.warn({ id: ev.id, kind: ev.kind, outcome: handled.outcome }, "chain event not applied");
    }

    try {
      await db.processedChainEvent.create({
        data: {
          id: ev.id,
          kind: ev.kind,
          signature: ev.signature,
          orderId: handled.orderId,
          outcome: handled.outcome,
        },
      });
    } catch (e) {
      // A concurrent delivery of the same id won the insert; handlers are idempotent.
      if (e instanceof Prisma.PrismaClientKnownRequestError && e.code === "P2002") {
        return { ok: true, duplicate: true };
      }
      throw e;
    }
    reply.code(200);
    return { ok: true, duplicate: false, outcome: handled.outcome };
  });
}
