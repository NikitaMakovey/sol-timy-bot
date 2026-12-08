import { useCallback, useMemo, useState } from "react";
import { PublicKey } from "@solana/web3.js";
import { useQueryClient } from "@tanstack/react-query";
import { CheckCircle2, ExternalLink, PartyPopper, ShieldCheck } from "lucide-react";
import { Dialog } from "@/components/ui/dialog";
import { Button } from "@/components/ui/button";
import { api, ApiError } from "@/lib/api";
import { useWallet } from "@/lib/wallet";
import { awaitConfirmation, buildPaymentTx } from "@/lib/payment";
import { EscrowTxError, useEscrow, useSaleAccount } from "@/lib/escrowClient";
import { lamportsToSol, shortAddress } from "@/lib/utils";
import type { CreateOrderResponse, EscrowIntent, EventTeaser, Order } from "@/lib/types";

type Step =
  | { k: "confirm" }
  | { k: "reserving" }
  | { k: "paying" }
  | { k: "delivering" }
  // escrow: wallet approval → chain confirmation → server sync
  | { k: "signing" }
  | { k: "confirming"; signature: string | null }
  | { k: "syncing"; signature: string }
  | { k: "done"; order: Order; signature: string | null }
  | { k: "error"; message: string; retry: (() => void) | null; retryLabel?: string; signature?: string | null };

const BUSY_TEXT: Partial<Record<Step["k"], string>> = {
  reserving: "Reserving your ticket…",
  paying: "Approve the payment in your wallet…",
  delivering: "Payment confirmed — transferring your NFT ticket…",
  signing: "Approve the purchase in your wallet…",
  confirming: "Confirming on Solana — payment and ticket move in one transaction…",
  syncing: "Ticket received — registering it with SolTimy…",
};

/** Server confirm after an escrow buy: the NFT is already the buyer's, so retry transient failures. */
const SYNC_BACKOFF_MS = [0, 1500, 3000, 6000];

function explorerTx(signature: string): string {
  return `https://explorer.solana.com/tx/${signature}?cluster=devnet`;
}

interface Props {
  open: boolean;
  onClose: () => void;
  event: EventTeaser;
}

/**
 * Purchase flow (spec §6.3): reserve → pay SOL (with order-id memo) →
 * server verifies + transfers an existing NFT from treasury inventory.
 * Payment and delivery are two steps; on a delivery hiccup the same order is
 * retried via /confirm — never a double charge.
 */
export function BuyTicketDialog({ open, onClose, event }: Props) {
  const { address, signAndSendTransaction } = useWallet();
  const escrow = useEscrow();
  const [step, setStep] = useState<Step>({ k: "confirm" });
  const queryClient = useQueryClient();
  const isEscrow = event.sellMode === "escrow";
  // Escrow buyers pay the on-chain Sale price, never the listing's DB price.
  const salePk = useMemo(
    () => (isEscrow && event.escrowSale ? new PublicKey(event.escrowSale) : null),
    [isEscrow, event.escrowSale],
  );
  const saleQ = useSaleAccount(open ? salePk : null);
  const escrowPrice = saleQ.data?.priceLamports ?? null;
  const shownPrice: bigint | null = isEscrow ? escrowPrice : BigInt(event.priceLamports);
  const isFree = shownPrice === 0n;
  const priceLabel = shownPrice === null ? "…" : lamportsToSol(Number(shownPrice));

  const finish = useCallback(
    (order: Order, signature: string | null = null) => {
      setStep({ k: "done", order, signature });
      void queryClient.invalidateQueries({ queryKey: ["event", event.id] });
      void queryClient.invalidateQueries({ queryKey: ["myTickets"] });
    },
    [queryClient, event.id],
  );

  const confirmDelivery = useCallback(
    async (orderId: string, signature: string | null) => {
      setStep({ k: "delivering" });
      try {
        const res = await api<{ order: Order }>("POST", `/orders/${orderId}/confirm`, {
          signature: signature ?? undefined,
        });
        finish(res.order);
      } catch (e) {
        const msg = e instanceof ApiError ? e.message : "Delivery failed";
        // payment already made — retry only re-attempts the NFT transfer
        setStep({ k: "error", message: msg, retry: () => void confirmDelivery(orderId, signature) });
      }
    },
    [finish],
  );

  /**
   * After a confirmed escrow `buy` the NFT is already in the buyer's wallet;
   * this only lets the server record it (the indexer webhook usually beats
   * us to it — /confirm is idempotent either way).
   */
  const syncEscrowOrder = useCallback(
    async (orderId: string, signature: string) => {
      setStep({ k: "syncing", signature });
      let lastError = "Could not reach SolTimy";
      for (const delay of SYNC_BACKOFF_MS) {
        if (delay) await new Promise((r) => setTimeout(r, delay));
        try {
          const res = await api<{ order: Order }>("POST", `/orders/${orderId}/confirm`, { signature });
          finish(res.order, signature);
          return;
        } catch (e) {
          lastError = e instanceof ApiError ? e.message : lastError;
          if (e instanceof ApiError && (e.status === 401 || e.status === 403 || e.status === 404)) break;
        }
      }
      setStep({
        k: "error",
        message: `Your ticket NFT is already in your wallet, but SolTimy hasn't recorded it yet (${lastError}). It will appear shortly — or retry now.`,
        retry: () => void syncEscrowOrder(orderId, signature),
        retryLabel: "Retry sync",
        signature,
      });
    },
    [finish],
  );

  const payEscrow = useCallback(
    async (order: Order, intent: EscrowIntent, agreedPrice: bigint) => {
      setStep({ k: "signing" });
      let signature: string;
      try {
        signature = await escrow.buy(order.id, intent, agreedPrice, (sig) =>
          setStep({ k: "confirming", signature: sig }),
        );
      } catch (e) {
        const landed = e instanceof EscrowTxError ? e.signature : null;
        // Nothing moved (never sent, or failed on chain): release the
        // reservation now so a retry is not blocked by the per-wallet limit.
        // If an unconfirmed tx does land after all, the server still records it.
        if (!(e instanceof EscrowTxError) || landed === null || e.failedOnChain) {
          void api("POST", `/orders/${order.id}/cancel`, {}).catch(() => undefined);
        }
        setStep({
          k: "error",
          message:
            e instanceof EscrowTxError
              ? landed
                ? `${e.message} The transaction failed, so no SOL was charged.`
                : e.message
              : "Purchase failed. No SOL left your wallet.",
          retry: null,
          signature: landed,
        });
        return;
      }
      await syncEscrowOrder(order.id, signature);
    },
    [escrow, syncEscrowOrder],
  );

  const start = useCallback(async () => {
    if (!address) return;
    if (shownPrice === null) {
      setStep({ k: "error", message: "Could not load the on-chain price — try again in a moment.", retry: null });
      return;
    }
    setStep({ k: "reserving" });
    let res: CreateOrderResponse;
    try {
      res = await api<CreateOrderResponse>("POST", `/events/${event.id}/orders`, {});
    } catch (e) {
      const msg = e instanceof ApiError ? e.message : "Could not reserve a ticket";
      setStep({ k: "error", message: msg, retry: null });
      return;
    }
    const { order, payment } = res;

    if (order.status === "fulfilled") {
      finish(order); // free ticket — delivered synchronously
      return;
    }
    if (res.escrow) {
      await payEscrow(order, res.escrow, shownPrice);
      return;
    }
    if (!payment) {
      setStep({ k: "error", message: "No payment intent returned", retry: null });
      return;
    }

    setStep({ k: "paying" });
    try {
      const { tx, blockhash, lastValidBlockHeight } = await buildPaymentTx(address, payment);
      const signature = await signAndSendTransaction(tx);
      setStep({ k: "delivering" });
      await awaitConfirmation(signature, blockhash, lastValidBlockHeight);
      await confirmDelivery(order.id, signature);
    } catch (e) {
      const msg =
        e instanceof ApiError
          ? e.message
          : "Payment was not completed (rejected or failed). No SOL left your wallet unless the transaction confirmed.";
      setStep({ k: "error", message: msg, retry: null });
    }
  }, [address, event.id, shownPrice, signAndSendTransaction, confirmDelivery, finish, payEscrow]);

  const close = () => {
    setStep({ k: "confirm" });
    onClose();
  };

  return (
    <Dialog open={open} onClose={close} title={isFree ? "Get ticket" : "Buy ticket"}>
      {step.k === "confirm" && (
        <div className="space-y-4">
          <div className="bg-elevated rounded-field p-3.5 space-y-1.5 text-sm">
            <div className="flex justify-between">
              <span className="text-muted">Event</span>
              <span className="font-medium text-right">{event.title}</span>
            </div>
            <div className="flex justify-between">
              <span className="text-muted">Price</span>
              <span className="font-semibold text-mint">{priceLabel}</span>
            </div>
            <div className="flex justify-between">
              <span className="text-muted">You receive</span>
              <span className="text-right">1 NFT from {event.collectionName ?? "the collection"}</span>
            </div>
          </div>
          {isEscrow ? (
            <p className="text-xs text-muted leading-relaxed flex gap-1.5">
              <ShieldCheck className="h-3.5 w-3.5 shrink-0 mt-0.5 text-mint" />
              Escrow sale: your payment and the NFT transfer happen in one on-chain transaction —
              either you get the ticket or nothing is charged.
            </p>
          ) : (
            <p className="text-xs text-muted leading-relaxed">
              An existing NFT from the host's collection is transferred to your wallet — nothing is
              minted. It appears in Phantom and unlocks the event details.
            </p>
          )}
          <Button size="lg" variant={isFree ? "mint" : "primary"} onClick={start} disabled={shownPrice === null}>
            {isFree ? "Get free ticket" : `Pay ${priceLabel}`}
          </Button>
        </div>
      )}

      {BUSY_TEXT[step.k] && (
        <div className="py-8 text-center space-y-3" aria-live="polite">
          <div className="mx-auto h-10 w-10 rounded-full border-2 border-accent border-t-transparent animate-spin" />
          <p className="text-sm text-muted">{BUSY_TEXT[step.k]}</p>
          {(step.k === "confirming" || step.k === "syncing") && step.signature && (
            <a
              href={explorerTx(step.signature)}
              target="_blank"
              rel="noreferrer"
              className="inline-flex items-center gap-1.5 text-xs text-accent hover:underline"
            >
              {shortAddress(step.signature, 6)} <ExternalLink className="h-3 w-3" />
            </a>
          )}
        </div>
      )}

      {step.k === "done" && (
        <div className="py-4 text-center space-y-4">
          <PartyPopper className="h-12 w-12 text-mint mx-auto" />
          <div>
            <div className="font-semibold text-lg">You're in!</div>
            <p className="text-sm text-muted mt-1">
              Ticket NFT {shortAddress(step.order.nftMint ?? "", 6)} is now in your wallet.
            </p>
          </div>
          {(step.signature ?? step.order.transferSig) && (
            <a
              href={explorerTx((step.signature ?? step.order.transferSig) as string)}
              target="_blank"
              rel="noreferrer"
              className="inline-flex items-center gap-1.5 text-xs text-accent hover:underline"
            >
              View transfer on Solana Explorer <ExternalLink className="h-3 w-3" />
            </a>
          )}
          <Button size="lg" variant="secondary" onClick={close}>
            <CheckCircle2 className="h-4 w-4" /> Done
          </Button>
        </div>
      )}

      {step.k === "error" && (
        <div className="py-4 text-center space-y-4">
          <p className="text-sm text-danger">{step.message}</p>
          {step.signature && (
            <a
              href={explorerTx(step.signature)}
              target="_blank"
              rel="noreferrer"
              className="inline-flex items-center gap-1.5 text-xs text-accent hover:underline"
            >
              View transaction <ExternalLink className="h-3 w-3" />
            </a>
          )}
          {step.retry ? (
            <Button size="lg" onClick={step.retry}>
              {step.retryLabel ?? "Retry delivery"}
            </Button>
          ) : (
            <Button size="lg" variant="secondary" onClick={() => setStep({ k: "confirm" })}>
              Back
            </Button>
          )}
        </div>
      )}
    </Dialog>
  );
}
