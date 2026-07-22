import { useCallback, useEffect, useRef, useState } from "react";
import { QRCodeSVG } from "qrcode.react";
import { RefreshCw, ShieldCheck } from "lucide-react";
import { Dialog } from "@/components/ui/dialog";
import { Button } from "@/components/ui/button";
import { useWallet } from "@/lib/wallet";
import { buildQrValue, createDelegation, QR_ROTATE_SECONDS, type Delegation } from "@/lib/qr";
import { shortAddress } from "@/lib/utils";

interface Props {
  open: boolean;
  onClose: () => void;
  eventId: string;
  eventTitle: string;
  nftMint: string;
}

/**
 * Rotating anti-screenshot ticket QR (spec §7). Opening the dialog asks the
 * wallet for ONE signature (the check-in delegation); after that the QR
 * refreshes itself every 40s without further popups.
 */
export function TicketQrDialog({ open, onClose, eventId, eventTitle, nftMint }: Props) {
  const { address, signMessage } = useWallet();
  const [delegation, setDelegation] = useState<Delegation | null>(null);
  const [qrValue, setQrValue] = useState<string | null>(null);
  const [secondsLeft, setSecondsLeft] = useState(QR_ROTATE_SECONDS);
  const [error, setError] = useState<string | null>(null);
  const [authorizing, setAuthorizing] = useState(false);
  const delegationRef = useRef<Delegation | null>(null);

  const rotate = useCallback(() => {
    const d = delegationRef.current;
    if (!d) return;
    setQrValue(buildQrValue(d, nftMint));
    setSecondsLeft(QR_ROTATE_SECONDS);
  }, [nftMint]);

  const authorize = useCallback(async () => {
    if (!address) return;
    setAuthorizing(true);
    setError(null);
    try {
      const d = await createDelegation(eventId, address, signMessage);
      delegationRef.current = d;
      setDelegation(d);
    } catch {
      setError("Signature declined — the QR needs one wallet signature to activate.");
    } finally {
      setAuthorizing(false);
    }
  }, [address, eventId, signMessage]);

  // Acquire the delegation when the dialog opens; drop everything on close.
  useEffect(() => {
    if (open && !delegationRef.current) void authorize();
    if (!open) {
      delegationRef.current = null;
      setDelegation(null);
      setQrValue(null);
      setError(null);
    }
  }, [open, authorize]);

  useEffect(() => {
    if (!delegation) return;
    rotate();
    const tick = setInterval(() => {
      setSecondsLeft((s) => {
        if (s <= 1) {
          rotate();
          return QR_ROTATE_SECONDS;
        }
        return s - 1;
      });
    }, 1000);
    return () => clearInterval(tick);
  }, [delegation, rotate]);

  return (
    <Dialog open={open} onClose={onClose} title="Ticket QR">
      <div className="flex flex-col items-center gap-4">
        <div className="text-center">
          <div className="text-sm font-medium">{eventTitle}</div>
          <div className="text-xs text-muted font-mono mt-0.5">NFT {shortAddress(nftMint, 6)}</div>
        </div>

        {qrValue ? (
          <>
            <div className="bg-white p-4 rounded-card">
              <QRCodeSVG value={qrValue} size={236} level="M" />
            </div>
            <div className="flex items-center gap-2 text-xs text-muted">
              <span className="relative flex h-2 w-2">
                <span className="animate-ping absolute inline-flex h-full w-full rounded-full bg-mint opacity-60" />
                <span className="relative inline-flex rounded-full h-2 w-2 bg-mint" />
              </span>
              refreshes in {secondsLeft}s — screenshots go stale
            </div>
            <div className="flex items-center gap-1.5 text-[11px] text-muted/80">
              <ShieldCheck className="h-3.5 w-3.5 text-mint" />
              Cryptographically signed by your wallet
            </div>
          </>
        ) : error ? (
          <div className="text-center space-y-3 py-6">
            <p className="text-sm text-danger">{error}</p>
            <Button variant="secondary" onClick={authorize} loading={authorizing}>
              <RefreshCw className="h-4 w-4" /> Try again
            </Button>
          </div>
        ) : (
          <div className="py-10 text-sm text-muted animate-pulse">
            Approve the signature in your wallet…
          </div>
        )}
      </div>
    </Dialog>
  );
}
