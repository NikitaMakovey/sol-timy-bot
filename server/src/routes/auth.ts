import type { FastifyInstance } from "fastify";
import { PublicKey } from "@solana/web3.js";
import { db } from "../db.js";
import { issueNonce, verifySiws } from "../lib/siws.js";
import { badRequest } from "../lib/errors.js";

function assertWallet(wallet: unknown): string {
  if (typeof wallet !== "string") throw badRequest("bad_wallet", "wallet is required");
  try {
    return new PublicKey(wallet).toBase58();
  } catch {
    throw badRequest("bad_wallet", "wallet is not a valid Solana public key");
  }
}

export async function authRoutes(app: FastifyInstance): Promise<void> {
  // Step 1 of SIWS: hand the client a one-shot message to sign.
  app.post("/auth/nonce", async (req) => {
    const { wallet } = (req.body ?? {}) as { wallet?: string };
    return issueNonce(assertWallet(wallet));
  });

  // Step 2: verify the signature, upsert the user, mint a session JWT.
  app.post("/auth/verify", async (req) => {
    const body = (req.body ?? {}) as {
      wallet?: string;
      nonce?: string;
      issuedAt?: string;
      signature?: string;
    };
    const wallet = assertWallet(body.wallet);
    if (!body.nonce || !body.issuedAt || !body.signature) {
      throw badRequest("bad_request", "nonce, issuedAt and signature are required");
    }
    verifySiws({
      wallet,
      nonce: body.nonce,
      issuedAt: body.issuedAt,
      signature: body.signature,
    });
    const existing = await db.user.findUnique({ where: { wallet } });
    const user =
      existing ?? (await db.user.create({ data: { wallet } }));
    const token = await app.jwt.sign({ wallet }, { expiresIn: "7d" });
    return { token, user, isNewUser: !existing || !existing.displayName };
  });
}
