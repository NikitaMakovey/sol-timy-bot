import { useState } from "react";
import { Link } from "react-router-dom";
import { useQuery } from "@tanstack/react-query";
import { QrCode, Ticket as TicketIcon } from "lucide-react";
import { api } from "@/lib/api";
import { useAuth } from "@/lib/auth";
import { assetUrl } from "@/lib/config";
import type { Ticket } from "@/lib/types";
import { formatDay, shortAddress } from "@/lib/utils";
import { Button } from "@/components/ui/button";
import { Card, CardBody } from "@/components/ui/card";
import { Badge } from "@/components/ui/badge";
import { TicketQrDialog } from "@/components/TicketQrDialog";

export function MyTicketsPage() {
  const { wallet } = useAuth();
  const [qrFor, setQrFor] = useState<Ticket | null>(null);

  const { data, isLoading } = useQuery({
    queryKey: ["myTickets"],
    queryFn: () => api<{ tickets: Ticket[] }>("GET", "/me/tickets"),
    enabled: Boolean(wallet),
  });

  if (!wallet) {
    return <div className="text-center py-20 text-sm text-muted">Connect your wallet to see your tickets.</div>;
  }

  return (
    <div className="space-y-4 pb-10">
      <h1 className="text-2xl font-bold tracking-tight pt-2">My tickets</h1>

      {isLoading ? (
        <div className="h-32 rounded-card bg-card border border-border animate-pulse" />
      ) : data?.tickets.length ? (
        <div className="space-y-3">
          {data.tickets.map((t) => {
            const banner = assetUrl(t.event.bannerUrl);
            return (
              <Card key={t.id} className="overflow-hidden">
                <div className="flex">
                  <Link to={`/e/${t.event.id}`} className="w-24 shrink-0 bg-elevated">
                    {banner ? (
                      <img src={banner} alt="" className="h-full w-full object-cover" />
                    ) : (
                      <div
                        className="h-full w-full flex items-center justify-center text-white/20"
                        style={{ background: "linear-gradient(135deg, #8b5cff33, #14f19522)" }}
                      >
                        <TicketIcon className="h-6 w-6" />
                      </div>
                    )}
                  </Link>
                  <CardBody className="flex-1 min-w-0 space-y-1.5">
                    <div className="flex items-start justify-between gap-2">
                      <Link to={`/e/${t.event.id}`} className="font-semibold text-sm leading-snug hover:underline">
                        {t.event.title}
                      </Link>
                      {t.checkedInAt ? <Badge tone="mint">used</Badge> : <Badge tone="accent">valid</Badge>}
                    </div>
                    <div className="text-xs text-muted">
                      {formatDay(t.event.startDay)} · {t.event.locationName}
                    </div>
                    <div className="text-[10px] text-muted/70 font-mono">NFT {shortAddress(t.nftMint, 6)}</div>
                    <Button
                      size="sm"
                      variant="mint"
                      className="mt-1"
                      disabled={Boolean(t.checkedInAt)}
                      onClick={() => setQrFor(t)}
                    >
                      <QrCode className="h-3.5 w-3.5" /> Show QR
                    </Button>
                  </CardBody>
                </div>
              </Card>
            );
          })}
        </div>
      ) : (
        <div className="text-center py-16 space-y-2">
          <TicketIcon className="h-8 w-8 text-muted mx-auto" />
          <p className="text-sm text-muted">No tickets yet — grab one from an event page.</p>
          <Link to="/" className="text-sm text-accent hover:underline">
            Browse events
          </Link>
        </div>
      )}

      {qrFor && (
        <TicketQrDialog
          open={Boolean(qrFor)}
          onClose={() => setQrFor(null)}
          eventId={qrFor.event.id}
          eventTitle={qrFor.event.title}
          nftMint={qrFor.nftMint}
        />
      )}
    </div>
  );
}
