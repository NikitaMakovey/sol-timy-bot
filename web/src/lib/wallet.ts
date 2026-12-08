import { useMemo } from "react";
import { useAccounts, useSolana } from "@phantom/react-sdk";
import bs58 from "bs58";

/**
 * Thin adapter over the Phantom SDK (spec §9: keep platform glue isolated so
 * the core app stays portable to a Telegram Mini App). Everything else in the
 * app talks to THIS module, never to the SDK directly.
 */
export function useWallet() {
  const accounts = useAccounts();
  const { solana, isAvailable } = useSolana();

  const address = useMemo(() => {
    const sol = accounts?.find((a) => String(a.addressType).toLowerCase() === "solana");
    return sol?.address ?? null;
  }, [accounts]);

  return {
    address,
    isConnected: Boolean(address),
    isAvailable,
    /** Sign an arbitrary message; returns a bs58 signature (SIWS + check-in delegation). */
    signMessage: async (message: string): Promise<string> => {
      const { signature } = await solana.signMessage(message);
      return bs58.encode(signature);
    },
    /** Sign + send a prepared transaction (escrow create_sale / deposit / withdraw / buy). */
    signAndSendTransaction: async (tx: unknown): Promise<string> => {
      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      const { signature } = await solana.signAndSendTransaction(tx as any);
      return signature;
    },
    /** Best-effort: embedded wallets can hop networks programmatically. */
    ensureDevnet: async (): Promise<void> => {
      try {
        await solana.switchNetwork("devnet");
      } catch {
        /* injected Phantom: user controls the network in wallet settings */
      }
    },
  };
}
