import { Buffer } from "buffer";
import {
  Connection,
  PublicKey,
  SystemProgram,
  Transaction,
  TransactionInstruction,
} from "@solana/web3.js";
import { RPC_URL } from "./config";
import type { PaymentIntent } from "./types";

const MEMO_PROGRAM = new PublicKey("MemoSq4gqABAXKb96qnH8TysNcWxMyWCqXgDLGmfcHr");

export const connection = new Connection(RPC_URL, "confirmed");

/**
 * Ticket payment (spec §6.3 step 3): plain SOL transfer to the host's payout
 * wallet + a Memo with the order id so the server can bind the signature to
 * exactly this order. Returns the tx to pass to signAndSendTransaction.
 */
export async function buildPaymentTx(
  buyer: string,
  intent: PaymentIntent,
): Promise<{ tx: Transaction; blockhash: string; lastValidBlockHeight: number }> {
  const buyerPk = new PublicKey(buyer);
  const { blockhash, lastValidBlockHeight } = await connection.getLatestBlockhash("confirmed");
  const tx = new Transaction({ feePayer: buyerPk, blockhash, lastValidBlockHeight }).add(
    SystemProgram.transfer({
      fromPubkey: buyerPk,
      toPubkey: new PublicKey(intent.payTo),
      lamports: intent.lamports,
    }),
    new TransactionInstruction({
      keys: [],
      programId: MEMO_PROGRAM,
      data: Buffer.from(intent.memo, "utf8"),
    }),
  );
  return { tx, blockhash, lastValidBlockHeight };
}

export async function awaitConfirmation(
  signature: string,
  blockhash: string,
  lastValidBlockHeight: number,
): Promise<void> {
  await connection.confirmTransaction({ signature, blockhash, lastValidBlockHeight }, "confirmed");
}
