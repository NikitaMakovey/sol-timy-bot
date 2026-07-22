import { useCallback, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { CheckCircle2, ExternalLink, PartyPopper } from "lucide-react";
import { Dialog } from "@/components/ui/dialog";
import { Button } from "@/components/ui/button";
import { api, ApiError } from "@/lib/api";
import { useWallet } from "@/lib/wallet";
import { awaitConfirmation, buildPaymentTx } from "@/lib/payment";
import { lamportsToSol, shortAddress } from "@/lib/utils";
import type { EventTeaser, Order, PaymentIntent } from "@/lib/types";

type Step =
  | { k: "confirm" }
  | { k: "reserving" }
  | { k: "paying" }
  | { k: "delivering" }
  | { k: "done"; order: Order }
  | { k: "error"; message: string; retry: (() => void) | null };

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
  const [step, setStep] = useState<Step>({ k: "confirm" });
  const queryClient = useQueryClient();
  const isFree = event.priceLamports === 0;

  const finish = useCallback(
    (order: Order) => {
      setStep({ k: "done", order });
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

  const start = useCallback(async () => {
    if (!address) return;
    setStep({ k: "reserving" });
    let order: Order;
    let payment: PaymentIntent | null;
    try {
      const res = await api<{ order: Order; payment: PaymentIntent | null }>(
        "POST",
        `/events/${event.id}/orders`,
        {},
      );
      order = res.order;
      payment = res.payment;
    } catch (e) {
      const msg = e instanceof ApiError ? e.message : "Could not reserve a ticket";
      setStep({ k: "error", message: msg, retry: null });
      return;
    }

    if (order.status === "fulfilled") {
      finish(order); // free ticket — delivered synchronously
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
  }, [address, event.id, signAndSendTransaction, confirmDelivery, finish]);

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
              <span className="font-semibold text-mint">{lamportsToSol(event.priceLamports)}</span>
            </div>
            <div className="flex justify-between">
              <span className="text-muted">You receive</span>
              <span className="text-right">1 NFT from {event.collectionName ?? "the collection"}</span>
            </div>
          </div>
          <p className="text-xs text-muted leading-relaxed">
            An existing NFT from the host's collection is transferred to your wallet — nothing is
            minted. It appears in Phantom and unlocks the event details.
          </p>
          <Button size="lg" variant={isFree ? "mint" : "primary"} onClick={start}>
            {isFree ? "Get free ticket" : `Pay ${lamportsToSol(event.priceLamports)}`}
          </Button>
        </div>
      )}

      {(step.k === "reserving" || step.k === "paying" || step.k === "delivering") && (
        <div className="py-8 text-center space-y-3">
          <div className="mx-auto h-10 w-10 rounded-full border-2 border-accent border-t-transparent animate-spin" />
          <p className="text-sm text-muted">
            {step.k === "reserving" && "Reserving your ticket…"}
            {step.k === "paying" && "Approve the payment in your wallet…"}
            {step.k === "delivering" && "Payment confirmed — transferring your NFT ticket…"}
          </p>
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
          {step.order.transferSig && (
            <a
              href={`https://explorer.solana.com/tx/${step.order.transferSig}?cluster=devnet`}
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
          {step.retry ? (
            <Button size="lg" onClick={step.retry}>
              Retry delivery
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
