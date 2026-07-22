import { useRef, useState } from "react";
import { Scanner, type IDetectedBarcode } from "@yudiel/react-qr-scanner";
import { useQueryClient } from "@tanstack/react-query";
import { BadgeCheck, Ban, Clock4, HelpCircle, UserX } from "lucide-react";
import { api } from "@/lib/api";
import type { CheckinResponse, CheckinStatus } from "@/lib/types";
import { displayNameOf } from "@/lib/utils";
import { Avatar } from "@/components/ui/avatar";
import { cn } from "@/lib/utils";

const RESULT_STYLE: Record<CheckinStatus, { border: string; icon: typeof BadgeCheck; label: string }> = {
  admitted: { border: "border-mint bg-mint-soft", icon: BadgeCheck, label: "Admitted" },
  already_checked_in: { border: "border-warn bg-warn/10", icon: Ban, label: "Already checked in" },
  not_holder: { border: "border-danger bg-danger/10", icon: UserX, label: "Not a ticket holder" },
  expired: { border: "border-warn bg-warn/10", icon: Clock4, label: "QR expired — ask to refresh" },
  invalid: { border: "border-danger bg-danger/10", icon: HelpCircle, label: "Invalid QR" },
};

/**
 * Host door scanner (spec §7): every scan hits the backend which re-verifies
 * signatures, freshness, live on-chain ownership, and single-use state.
 */
export function ScannerPanel({ eventId }: { eventId: string }) {
  const [result, setResult] = useState<CheckinResponse | null>(null);
  const [busy, setBusy] = useState(false);
  const cooldownRef = useRef(0);
  const queryClient = useQueryClient();

  const onScan = async (codes: IDetectedBarcode[]) => {
    const raw = codes[0]?.rawValue;
    if (!raw || busy || Date.now() < cooldownRef.current) return;
    setBusy(true);
    try {
      const res = await api<CheckinResponse>("POST", `/events/${eventId}/checkin`, { qr: raw });
      setResult(res);
      if (res.status === "admitted") {
        void queryClient.invalidateQueries({ queryKey: ["dashboard", eventId] });
      }
    } catch (e) {
      setResult({ status: "invalid", message: e instanceof Error ? e.message : "Scan failed" });
    } finally {
      cooldownRef.current = Date.now() + 2500; // don't re-fire on the same frame
      setBusy(false);
    }
  };

  const style = result ? RESULT_STYLE[result.status] : null;
  const Icon = style?.icon ?? BadgeCheck;

  return (
    <div className="space-y-4">
      <div className="overflow-hidden rounded-card border border-border bg-black aspect-square relative">
        <Scanner
          onScan={(codes) => void onScan(codes)}
          formats={["qr_code"]}
          components={{ finder: false }}
          sound={false}
          styles={{ container: { width: "100%", height: "100%" } }}
        />
        <div className="absolute inset-0 pointer-events-none border-[32px] border-black/40 rounded-card" />
        <div className="absolute inset-x-0 bottom-3 text-center text-xs text-white/70">
          Point at the attendee's rotating ticket QR
        </div>
      </div>

      {result && style && (
        <div className={cn("rounded-card border-2 p-4 animate-fade-up", style.border)}>
          <div className="flex items-center gap-3">
            <Icon className="h-8 w-8 shrink-0" />
            <div className="min-w-0">
              <div className="font-semibold">{style.label}</div>
              {result.message && <div className="text-xs text-muted mt-0.5">{result.message}</div>}
            </div>
          </div>
          {result.attendee && (
            <div className="flex items-center gap-2.5 mt-3 pt-3 border-t border-border/60">
              <Avatar url={result.attendee.avatarUrl} name={displayNameOf(result.attendee)} />
              <div>
                <div className="text-sm font-medium">{displayNameOf(result.attendee)}</div>
                <div className="text-xs text-muted font-mono">{result.attendee.wallet.slice(0, 12)}…</div>
              </div>
            </div>
          )}
        </div>
      )}
    </div>
  );
}
