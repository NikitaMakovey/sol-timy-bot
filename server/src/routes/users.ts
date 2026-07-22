import type { FastifyInstance } from "fastify";
import { db } from "../db.js";
import { requireAuth, walletOf } from "../plugins/auth.js";
import { badRequest, notFound } from "../lib/errors.js";
import { publicUser } from "../lib/serialize.js";

/** Optional free-text field: absent → unchanged, empty/null → cleared. */
function cleanStr(v: unknown, max: number, field: string): string | null | undefined {
  if (v === undefined) return undefined;
  if (v === null || v === "") return null;
  if (typeof v !== "string") throw badRequest("bad_field", `${field} must be a string`);
  const t = v.trim();
  if (t.length > max) throw badRequest("bad_field", `${field} is longer than ${max} characters`);
  return t;
}

/** Required field: must be a non-empty string (the display name is mandatory). */
function requiredStr(v: unknown, max: number, field: string): string {
  if (typeof v !== "string") throw badRequest("bad_field", `${field} is required`);
  const t = v.trim();
  if (t === "") throw badRequest("bad_field", `${field} is required`);
  if (t.length > max) throw badRequest("bad_field", `${field} is longer than ${max} characters`);
  return t;
}

export async function userRoutes(app: FastifyInstance): Promise<void> {
  app.get("/me", { preHandler: requireAuth }, async (req) => {
    const user = await db.user.findUnique({ where: { wallet: walletOf(req) } });
    if (!user) throw notFound("User not found");
    return { user };
  });

  app.patch("/me", { preHandler: requireAuth }, async (req) => {
    const b = (req.body ?? {}) as Record<string, unknown>;
    const user = await db.user.update({
      where: { wallet: walletOf(req) },
      data: {
        displayName: requiredStr(b.displayName, 64, "displayName"),
        avatarUrl: cleanStr(b.avatarUrl, 500, "avatarUrl"),
        bio: cleanStr(b.bio, 500, "bio"),
        contact: cleanStr(b.contact, 200, "contact"),
      },
    });
    return { user };
  });

  app.get("/users/:wallet", async (req) => {
    const { wallet } = req.params as { wallet: string };
    const user = await db.user.findUnique({ where: { wallet } });
    if (!user) throw notFound("User not found");
    return { user: publicUser(user) };
  });
}
