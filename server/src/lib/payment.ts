import { connection } from "./solana.js";
import { badRequest } from "./errors.js";

/**
 * Verifies an on-chain SOL payment (spec §6.3 step 3): the buyer sends a plain
 * System transfer to the event's payout wallet plus a Memo carrying the order
 * id. The memo binds the signature to exactly one order; `paymentSig` is
 * unique in the DB so a signature can never pay for two orders.
 */
export async function verifyPayment(params: {
  signature: string;
  orderId: string;
  buyerWallet: string;
  payoutWallet: string;
  minLamports: bigint;
}): Promise<void> {
  let tx = null;
  for (let attempt = 0; attempt < 4 && !tx; attempt++) {
    tx = await connection.getParsedTransaction(params.signature, {
      commitment: "confirmed",
      maxSupportedTransactionVersion: 0,
    });
    if (!tx) await new Promise((r) => setTimeout(r, 1500));
  }
  if (!tx) throw badRequest("payment_not_found", "Transaction not found or not confirmed yet — try again");
  if (tx.meta?.err) throw badRequest("payment_failed", "Payment transaction failed on-chain");

  const keys = tx.transaction.message.accountKeys;
  const feePayer = keys[0]?.pubkey.toBase58();
  if (feePayer !== params.buyerWallet) {
    throw badRequest("payment_wrong_payer", "Payment was not sent by the buyer wallet");
  }

  const instructions = tx.transaction.message.instructions as Array<{
    program?: string;
    parsed?: unknown;
  }>;

  const memoOk = instructions.some(
    (ix) => ix.program === "spl-memo" && typeof ix.parsed === "string" && ix.parsed.includes(params.orderId),
  );
  if (!memoOk) throw badRequest("payment_wrong_memo", "Payment memo does not reference this order");

  let paidToPayout = 0n;
  for (const ix of instructions) {
    if (ix.program !== "system") continue;
    const parsed = ix.parsed as { type?: string; info?: { destination?: string; lamports?: number } };
    if (parsed?.type === "transfer" && parsed.info?.destination === params.payoutWallet) {
      paidToPayout += BigInt(parsed.info.lamports ?? 0);
    }
  }
  if (paidToPayout < params.minLamports) {
    throw badRequest(
      "payment_underpaid",
      `Payment of ${paidToPayout} lamports is below the ticket price ${params.minLamports}`,
    );
  }
}
