import fs from "node:fs";
import Fastify, { type FastifyInstance, type FastifyServerOptions } from "fastify";
import cors from "@fastify/cors";
import jwt from "@fastify/jwt";
import multipart from "@fastify/multipart";
import fastifyStatic from "@fastify/static";
import { env } from "./env.js";
import { AppError } from "./lib/errors.js";
import { defaultServices, type Services } from "./services.js";
import { authRoutes } from "./routes/auth.js";
import { userRoutes } from "./routes/users.js";
import { eventRoutes } from "./routes/events.js";
import { orderRoutes } from "./routes/orders.js";
import { checkinRoutes } from "./routes/checkin.js";
import { uploadRoutes } from "./routes/uploads.js";
import { internalRoutes } from "./routes/internal.js";

// Lamports fit in a double far beyond demo scale (2^53 ≈ 9M SOL).
(BigInt.prototype as unknown as { toJSON: () => number }).toJSON = function () {
  return Number(this);
};

export interface BuildAppOptions {
  /** Override chain side effects (tests). Unspecified members use production wiring. */
  services?: Partial<Services>;
  logger?: FastifyServerOptions["logger"];
}

/** Builds the fully-wired Fastify app without listening (used by index.ts and tests). */
export async function buildApp(opts: BuildAppOptions = {}): Promise<FastifyInstance> {
  fs.mkdirSync(env.uploadDir, { recursive: true });

  const app = Fastify({ logger: opts.logger ?? { level: "info" } });
  app.decorate("services", { ...defaultServices(), ...opts.services });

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
    const status = (err as { statusCode?: number }).statusCode;
    if (typeof status === "number" && status >= 400 && status < 500) {
      // Fastify's own client errors (bad JSON, unsupported media type, body too large…)
      reply.code(status).send({ error: "bad_request", message: (err as Error).message });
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
  await app.register(internalRoutes);

  return app;
}
