import fs from "node:fs";
import Fastify from "fastify";
import cors from "@fastify/cors";
import jwt from "@fastify/jwt";
import multipart from "@fastify/multipart";
import fastifyStatic from "@fastify/static";
import { env } from "./env.js";
import { AppError } from "./lib/errors.js";
import { authRoutes } from "./routes/auth.js";
import { userRoutes } from "./routes/users.js";
import { eventRoutes } from "./routes/events.js";
import { orderRoutes } from "./routes/orders.js";
import { checkinRoutes } from "./routes/checkin.js";
import { uploadRoutes } from "./routes/uploads.js";

// Lamports fit in a double far beyond demo scale (2^53 ≈ 9M SOL).
(BigInt.prototype as unknown as { toJSON: () => number }).toJSON = function () {
  return Number(this);
};

async function main(): Promise<void> {
  fs.mkdirSync(env.uploadDir, { recursive: true });

  const app = Fastify({ logger: { level: "info" } });

  await app.register(cors, {
    origin: [env.webOrigin],
    credentials: false,
    methods: ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"],
    allowedHeaders: ["Content-Type", "Authorization"],
  });
  await app.register(jwt, { secret: env.sessionSecret });
  await app.register(multipart, { limits: { fileSize: 8 * 1024 * 1024, files: 1 } });
  await app.register(fastifyStatic, { root: env.uploadDir, prefix: "/uploads/" });

  app.setErrorHandler((err, req, reply) => {
    if (err instanceof AppError) {
      reply.code(err.statusCode).send({ error: err.code, message: err.message });
      return;
    }
    req.log.error(err);
    reply.code(500).send({ error: "internal", message: "Something went wrong" });
  });

  app.get("/health", async () => ({ ok: true }));

  await app.register(authRoutes);
  await app.register(userRoutes);
  await app.register(eventRoutes);
  await app.register(orderRoutes);
  await app.register(checkinRoutes);
  await app.register(uploadRoutes);

  await app.listen({ port: env.port, host: "0.0.0.0" });
}

main().catch((e) => {
  console.error(e);
  process.exit(1);
});
