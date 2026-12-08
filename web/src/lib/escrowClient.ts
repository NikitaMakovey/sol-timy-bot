import { useCallback, useMemo } from "react";
import { useQuery } from "@tanstack/react-query";
import {
  PublicKey,
  Transaction,
  TransactionExpiredBlockheightExceededError,
  type TransactionInstruction,
} from "@solana/web3.js";
import { connection } from "./payment";
import { useWallet } from "./wallet";
import {
  ESCROW_PROGRAM_ID,
  buyIx,
  createSaleIx,
  depositIx,
  describeEscrowError,
  eventIdFor,
  fetchCoreAssetsOwnedBy,
  fetchCoreCollection,
  fetchReceipt,
  fetchSale,
  findSalePda,
  orderRefForOrder,
  updateSaleIx,
  verifyDiscriminators,
  withdrawIx,
  type SaleAccount,
  type UpdateSaleArgs,
} from "./escrow";
import type { EscrowIntent } from "./types";

/**
 * Browser side of the escrow integration: wallet signing, confirmation and
 * error translation around the pure builders in ./escrow. Components use
 * `useEscrow()` and never assemble transactions themselves.
 */

/** How many deposit/withdraw instructions are packed into one transaction. */
const ASSET_MOVES_PER_TX = 4;

export class EscrowTxError extends Error {
  /** set when the transaction was submitted (it may or may not have landed) */
  readonly signature: string | null;
  /** true only when the chain reported the transaction as failed (nothing moved) */
  readonly failedOnChain: boolean;

  constructor(message: string, signature: string | null = null, failedOnChain = false) {
    super(message);
    this.name = "EscrowTxError";
    this.signature = signature;
    this.failedOnChain = failedOnChain;
  }
}

/** u64 decimal string → bigint, or null if absent/malformed. */
function parseLamports(v: string | number | undefined | null): bigint | null {
  if (typeof v === "number") return Number.isSafeInteger(v) && v >= 0 ? BigInt(v) : null;
  if (typeof v === "string" && /^\d{1,20}$/.test(v)) return BigInt(v);
  return null;
}

function walletErrorMessage(e: unknown): string {
  const known = describeEscrowError(e);
  if (known) return known;
  const msg = e instanceof Error ? e.message : typeof e === "string" ? e : "";
  const code = (e as { code?: unknown } | null)?.code;
  if (code === 4001 || /reject|denied|cancel/i.test(msg)) return "Request cancelled in your wallet.";
  if (/insufficient (funds|lamports)|0x1\b/i.test(msg)) return "Not enough SOL in your wallet for this transaction.";
  return msg || "The wallet could not send the transaction.";
}

let discriminatorsChecked: Promise<void> | null = null;
/** Cheap one-time self-check of the precomputed Anchor discriminators. */
function ensureDiscriminators(): Promise<void> {
  discriminatorsChecked ??= verifyDiscriminators();
  return discriminatorsChecked;
}


/** Sale PDA of an event: seeds `[b"sale", host, sha256(Event.id)]`. */
export async function salePdaForEvent(host: PublicKey, serverEventId: string): Promise<PublicKey> {
  return findSalePda(host, await eventIdFor(serverEventId))[0];
}

export function useEscrow() {
  const { address, signAndSendTransaction } = useWallet();

  const requireWallet = useCallback((): PublicKey => {
    if (!address) throw new EscrowTxError("Connect your wallet first.");
    return new PublicKey(address);
  }, [address]);

  /**
   * Sign + send `ixs` as one transaction and wait for `confirmed`. Throws
   * EscrowTxError with a human message (program errors are decoded).
   */
  const send = useCallback(
    async (ixs: TransactionInstruction[], onSubmitted?: (signature: string) => void): Promise<string> => {
      await ensureDiscriminators();
      const feePayer = requireWallet();
      const { blockhash, lastValidBlockHeight } = await connection.getLatestBlockhash("confirmed");
      const tx = new Transaction({ feePayer, blockhash, lastValidBlockHeight }).add(...ixs);

      let signature: string;
      try {
        signature = await signAndSendTransaction(tx);
      } catch (e) {
        throw new EscrowTxError(walletErrorMessage(e));
      }
      onSubmitted?.(signature);

      let err: unknown;
      try {
        ({ value: { err } } = await connection.confirmTransaction(
          { signature, blockhash, lastValidBlockHeight },
          "confirmed",
        ));
      } catch (e) {
        if (e instanceof TransactionExpiredBlockheightExceededError) {
          throw new EscrowTxError("The transaction expired before it landed — nothing was charged. Please try again.");
        }
        throw new EscrowTxError("Could not confirm the transaction. Check your wallet activity before retrying.", signature);
      }
      if (err) {
        throw new EscrowTxError(
          describeEscrowError(err) ?? `Transaction failed on-chain (${JSON.stringify(err)}).`,
          signature,
          true,
        );
      }
      return signature;
    },
    [requireWallet, signAndSendTransaction],
  );

  /**
   * Ensure the event's Sale PDA exists (host signs `create_sale` if not).
   * Idempotent: a sale created earlier is reused. Returns the Sale PDA.
   */
  const ensureSale = useCallback(
    async (p: {
      serverEventId: string;
      collection: string;
      priceLamports: bigint;
      maxPerWallet: number;
      payout?: string;
    }): Promise<{ sale: PublicKey; created: boolean }> => {
      const host = requireWallet();
      const collection = new PublicKey(p.collection);
      const eventId = await eventIdFor(p.serverEventId);
      const [sale] = findSalePda(host, eventId);

      const existing = await fetchSale(connection, sale);
      if (existing) {
        if (!existing.host.equals(host)) throw new EscrowTxError("This event's sale belongs to another wallet.");
        return { sale, created: false };
      }
      await assertHostControlsCollection(host, collection);
      await send([
        createSaleIx({
          host,
          payout: p.payout ? new PublicKey(p.payout) : host,
          collection,
          eventId,
          priceLamports: p.priceLamports,
          maxPerWallet: p.maxPerWallet,
        }),
      ]);
      return { sale, created: true };
    },
    [requireWallet, send],
  );

  /** Deposit assets into escrow, batched; resolves with one signature per tx. */
  const deposit = useCallback(
    async (sale: SaleAccount & { address: PublicKey }, assets: string[]): Promise<string[]> => {
      const host = requireWallet();
      const sigs: string[] = [];
      for (let i = 0; i < assets.length; i += ASSET_MOVES_PER_TX) {
        const chunk = assets.slice(i, i + ASSET_MOVES_PER_TX);
        sigs.push(
          await send(
            chunk.map((a) =>
              depositIx({ host, sale: sale.address, asset: new PublicKey(a), collection: sale.collection }),
            ),
          ),
        );
      }
      return sigs;
    },
    [requireWallet, send],
  );

  const withdraw = useCallback(
    async (sale: SaleAccount & { address: PublicKey }, asset: string): Promise<string> => {
      const host = requireWallet();
      return send([withdrawIx({ host, sale: sale.address, asset: new PublicKey(asset), collection: sale.collection })]);
    },
    [requireWallet, send],
  );

  /** `update_sale`: only the provided fields change (borsh Option::None for the rest). */
  const updateSale = useCallback(
    async (sale: PublicKey, args: UpdateSaleArgs): Promise<string> => {
      const host = requireWallet();
      return send([updateSaleIx({ host, sale, ...args })]);
    },
    [requireWallet, send],
  );

  const setPaused = useCallback(
    (sale: PublicKey, paused: boolean) => updateSale(sale, { paused }),
    [updateSale],
  );

  /**
   * Buyer side: validate the server's escrow intent against chain state, then
   * sign `buy` (payment + NFT transfer in one atomic instruction).
   * `shownPriceLamports` is the price the user agreed to in the UI: the buy
   * is refused if the quote or the live Sale price differ from it, and the
   * instruction carries it as `max_price_lamports`, so a price raised after
   * signing fails on chain (PriceChanged) instead of overcharging.
   */
  const buy = useCallback(
    async (
      orderId: string,
      intent: EscrowIntent,
      shownPriceLamports: bigint,
      onSubmitted?: (signature: string) => void,
    ): Promise<string> => {
      const buyer = requireWallet();
      if (intent.programId !== ESCROW_PROGRAM_ID.toBase58()) {
        throw new EscrowTxError(
          `Server escrow program ${intent.programId} does not match this app (${ESCROW_PROGRAM_ID.toBase58()}).`,
        );
      }
      let orderRef: Uint8Array;
      try {
        orderRef = orderRefForOrder(orderId, intent.orderRef, intent.orderRefEncoding);
      } catch (e) {
        throw new EscrowTxError(e instanceof Error ? e.message : "Invalid order reference");
      }
      const salePk = new PublicKey(intent.sale);
      const sale = await fetchSale(connection, salePk);
      if (!sale) throw new EscrowTxError("This event's on-chain sale is not set up yet.");
      if (sale.paused) throw new EscrowTxError(describeEscrowError({ Custom: 6000 }) ?? "Sales are paused.");
      const quoted = parseLamports(intent.maxPriceLamports ?? intent.priceLamports);
      if (quoted === null) throw new EscrowTxError("The server did not quote a price for this order.");
      if (quoted !== shownPriceLamports || sale.priceLamports !== shownPriceLamports) {
        throw new EscrowTxError(
          `The ticket price changed (now ${sale.priceLamports} lamports). Nothing was charged — review the new price and try again.`,
        );
      }
      if (sale.maxPerWallet > 0) {
        const receipt = await fetchReceipt(connection, salePk, buyer);
        if (receipt && receipt.count >= sale.maxPerWallet) {
          throw new EscrowTxError(describeEscrowError({ Custom: 6004 }) ?? "Wallet limit reached.");
        }
      }
      const ix = buyIx({
        buyer,
        sale: salePk,
        payout: sale.payout,
        asset: new PublicKey(intent.asset),
        collection: sale.collection,
        orderRef,
        maxPriceLamports: shownPriceLamports,
      });
      return send([ix], onSubmitted);
    },
    [requireWallet, send],
  );

  return useMemo(
    () => ({ address, send, ensureSale, deposit, withdraw, updateSale, setPaused, buy }),
    [address, send, ensureSale, deposit, withdraw, updateSale, setPaused, buy],
  );
}

/** Mirror of the program's create_sale check, for a readable error before signing. */
export async function assertHostControlsCollection(host: PublicKey, collection: PublicKey): Promise<void> {
  const col = await fetchCoreCollection(connection, collection);
  if (!col) {
    throw new EscrowTxError("Escrow sales need a Metaplex Core collection — this address is not one on this network.");
  }
  if (!col.updateAuthority.equals(host)) {
    throw new EscrowTxError(
      "Escrow sales require your wallet to be the collection's update authority.",
    );
  }
}

// ---------------------------------------------------------------------------
// Read hooks (react-query; chain is the source of truth for escrow state)
// ---------------------------------------------------------------------------

export const escrowKeys = {
  sale: (sale: string | null) => ["escrow", "sale", sale] as const,
  assets: (owner: string | null, collection: string) => ["escrow", "assets", owner, collection] as const,
  all: ["escrow"] as const,
};

/** Sale account (null = not created yet). */
export function useSaleAccount(sale: PublicKey | null) {
  return useQuery({
    queryKey: escrowKeys.sale(sale?.toBase58() ?? null),
    enabled: Boolean(sale),
    queryFn: async () => {
      const s = await fetchSale(connection, sale as PublicKey);
      return s ? { ...s, address: sale as PublicKey } : null;
    },
    refetchInterval: 20_000,
  });
}

/** Core assets of `collection` held by `owner` (a wallet or the Sale PDA). */
export function useCoreAssets(owner: PublicKey | null, collection: string) {
  return useQuery({
    queryKey: escrowKeys.assets(owner?.toBase58() ?? null, collection),
    enabled: Boolean(owner) && Boolean(collection),
    queryFn: () => fetchCoreAssetsOwnedBy(connection, owner as PublicKey, new PublicKey(collection)),
    refetchInterval: 30_000,
  });
}

/** Best-effort image from a Core asset's off-chain JSON (`uri`). */
export function useAssetImage(uri: string | null | undefined) {
  return useQuery({
    queryKey: ["assetImage", uri],
    enabled: Boolean(uri),
    staleTime: Infinity,
    retry: false,
    queryFn: async (): Promise<string | null> => {
      const res = await fetch(uri as string);
      if (!res.ok) return null;
      const json = (await res.json()) as { image?: unknown };
      return typeof json.image === "string" ? json.image : null;
    },
  });
}

/** Sale PDA (derived from host + server event id) + its on-chain account. */
export function useEventSale(
  serverEventId: string | null | undefined,
  hostWallet: string | null | undefined,
  enabled = true,
) {
  const pda = useQuery({
    queryKey: ["escrow", "pda", hostWallet, serverEventId],
    enabled: enabled && Boolean(serverEventId) && Boolean(hostWallet),
    staleTime: Infinity,
    queryFn: () => salePdaForEvent(new PublicKey(hostWallet as string), serverEventId as string),
  });
  const sale = useSaleAccount(pda.data ?? null);
  return { salePda: pda.data ?? null, sale, error: pda.error ?? sale.error };
}
