import fs from "node:fs";
import path from "node:path";
import crypto from "node:crypto";
import type { FastifyInstance } from "fastify";
import { env } from "../env.js";
import { requireAuth } from "../plugins/auth.js";
import { badRequest } from "../lib/errors.js";

const EXT_BY_MIME: Record<string, string> = {
  "image/png": ".png",
  "image/jpeg": ".jpg",
  "image/webp": ".webp",
  "image/gif": ".gif",
};

export async function uploadRoutes(app: FastifyInstance): Promise<void> {
  // Event banners only (spec §4: ticket art lives on the NFTs themselves).
  app.post("/uploads", { preHandler: requireAuth }, async (req) => {
    const file = await req.file();
    if (!file) throw badRequest("no_file", "Attach an image file");
    const ext = EXT_BY_MIME[file.mimetype];
    if (!ext) throw badRequest("bad_type", "Only png, jpeg, webp or gif images are allowed");
    const name = crypto.randomBytes(12).toString("hex") + ext;
    await fs.promises.writeFile(path.join(env.uploadDir, name), await file.toBuffer());
    return { url: `/uploads/${name}` };
  });
}
