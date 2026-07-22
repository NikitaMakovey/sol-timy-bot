import type { FastifyReply, FastifyRequest } from "fastify";
import { unauthorized } from "../lib/errors.js";

declare module "@fastify/jwt" {
  interface FastifyJWT {
    payload: { wallet: string };
    user: { wallet: string };
  }
}

/** preHandler: require a valid session; `req.user.wallet` is then set. */
export async function requireAuth(req: FastifyRequest, _reply: FastifyReply): Promise<void> {
  try {
    await req.jwtVerify();
  } catch {
    throw unauthorized();
  }
}

/** preHandler: attach the session if present, otherwise continue anonymously. */
export async function optionalAuth(req: FastifyRequest, _reply: FastifyReply): Promise<void> {
  try {
    await req.jwtVerify();
  } catch {
    /* anonymous */
  }
}

export function walletOf(req: FastifyRequest): string {
  return (req.user as { wallet: string }).wallet;
}

export function walletOrNull(req: FastifyRequest): string | null {
  return (req.user as { wallet: string } | null)?.wallet ?? null;
}
