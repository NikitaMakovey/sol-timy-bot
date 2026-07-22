import { useState } from "react";
import { Link, useParams } from "react-router-dom";
import { useQuery } from "@tanstack/react-query";
import { useModal } from "@phantom/react-sdk";
import {
  CalendarDays,
  Clock,
  Copy,
  ExternalLink,
  Lock,
  MapPin,
  QrCode,
  Settings2,
  Ticket,
  Unlock,
  Users,
} from "lucide-react";
import { api } from "@/lib/api";
import { useAuth } from "@/lib/auth";
import { assetUrl } from "@/lib/config";
import type { EventDetailResponse } from "@/lib/types";
import {
  displayNameOf,
  formatDateTime,
  formatDay,
  formatDuration,
  lamportsToSol,
  shortAddress,
} from "@/lib/utils";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { Card, CardBody } from "@/components/ui/card";
import { Avatar } from "@/components/ui/avatar";
import { useToast } from "@/components/ui/toast";
import { BuyTicketDialog } from "@/components/BuyTicketDialog";
import { TicketQrDialog } from "@/components/TicketQrDialog";

export function EventDetailPage() {
  const { id = "" } = useParams();
  const { wallet } = useAuth();
  const { open: openConnect } = useModal();
  const toast = useToast();
  const [buyOpen, setBuyOpen] = useState(false);
  const [qrOpen, setQrOpen] = useState(false);

  const { data, isLoading } = useQuery({
    queryKey: ["event", id, wallet],
    queryFn: () => api<EventDetailResponse>("GET", `/events/${id}`),
    refetchInterval: 20_000,
  });

  if (isLoading || !data) {
    return <div className="h-96 rounded-card bg-card border border-border animate-pulse mt-2" />;
  }

  const { event, inventory, viewer, gated } = data;
  const banner = assetUrl(event.bannerUrl);
  const soldOut = inventory !== null && inventory.remaining === 0;
  const myTicket = viewer.myTickets[0] ?? null;

  return (
    <div className="space-y-4 pb-8">
      <div className="relative -mx-4 sm:mx-0 sm:rounded-card overflow-hidden h-52 bg-elevated">
        {banner ? (
          <img src={banner} alt="" className="h-full w-full object-cover" />
        ) : (
          <div
            className="h-full w-full"
            style={{ background: "linear-gradient(135deg, #8b5cff40 0%, #14f19526 100%)" }}
          />
        )}
        <div className="absolute inset-x-0 bottom-0 h-24 bg-gradient-to-t from-bg to-transparent" />
      </div>

      <div className="space-y-3">
        <div className="flex items-start justify-between gap-3">
          <h1 className="text-2xl font-bold leading-tight">{event.title}</h1>
          <Badge tone={event.priceLamports === 0 ? "mint" : "accent"} className="mt-1 text-sm px-3 py-1">
            {lamportsToSol(event.priceLamports)}
          </Badge>
        </div>

        {event.host && (
          <Link to={`/u/${event.hostWallet}`} className="flex items-center gap-2 text-sm text-muted w-fit">
            <Avatar size="sm" url={event.host.avatarUrl} name={displayNameOf(event.host)} />
            hosted by <span className="text-ink">{displayNameOf(event.host)}</span>
          </Link>
        )}

        <div className="flex flex-wrap gap-x-5 gap-y-2 text-sm text-muted">
          <span className="flex items-center gap-1.5">
            <CalendarDays className="h-4 w-4" />
            {gated ? formatDateTime(gated.startAt) : `${formatDay(event.startDay)} · time unlocks with a ticket`}
          </span>
          <span className="flex items-center gap-1.5">
            <Clock className="h-4 w-4" /> {formatDuration(event.durationMinutes)}
          </span>
          <span className="flex items-center gap-1.5">
            <MapPin className="h-4 w-4" /> {event.locationName}
          </span>
        </div>

        {inventory && (
          <div className="flex items-center gap-2 text-xs text-muted">
            <Ticket className="h-3.5 w-3.5" />
            {soldOut ? (
              <span className="text-danger font-medium">Sold out</span>
            ) : (
              <>
                <span className="text-mint font-semibold">{inventory.remaining}</span> of{" "}
                {inventory.capacity} tickets left
              </>
            )}
            <span className="text-muted/50">·</span>
            <a
              className="inline-flex items-center gap-1 hover:text-ink"
              href={`https://explorer.solana.com/address/${event.collectionAddress}?cluster=devnet`}
              target="_blank"
              rel="noreferrer"
            >
              {event.collectionName ?? "collection"} <ExternalLink className="h-3 w-3" />
            </a>
          </div>
        )}

        {event.description && (
          <p className="text-sm text-ink/80 leading-relaxed whitespace-pre-wrap pt-1">{event.description}</p>
        )}
      </div>

      {/* ——— CTA / gated content ——— */}
      {viewer.isHost ? (
        <Card>
          <CardBody className="flex items-center justify-between gap-3">
            <div className="text-sm">
              <div className="font-medium">You're hosting this event</div>
              <div className="text-xs text-muted">Inventory, orders and the door scanner</div>
            </div>
            <Link to={`/e/${event.id}/manage`}>
              <Button variant="secondary" size="sm">
                <Settings2 className="h-4 w-4" /> Manage
              </Button>
            </Link>
          </CardBody>
        </Card>
      ) : !wallet ? (
        <Card>
          <CardBody className="space-y-3 text-center py-6">
            <Lock className="h-6 w-6 text-muted mx-auto" />
            <p className="text-sm text-muted">
              Exact time, precise location and the guest list unlock for ticket holders.
            </p>
            <Button size="lg" onClick={openConnect}>
              Connect wallet to continue
            </Button>
          </CardBody>
        </Card>
      ) : !viewer.isHolder ? (
        <Card>
          <CardBody className="space-y-3 text-center py-6">
            <Lock className="h-6 w-6 text-muted mx-auto" />
            <p className="text-sm text-muted">
              This content is token-gated — hold a ticket NFT from{" "}
              <span className="text-ink">{event.collectionName ?? "the collection"}</span> to unlock it.
            </p>
            <Button
              size="lg"
              variant={event.priceLamports === 0 ? "mint" : "primary"}
              disabled={soldOut || event.status !== "published"}
              onClick={() => setBuyOpen(true)}
            >
              {soldOut ? "Sold out" : event.priceLamports === 0 ? "Get free ticket" : "Buy ticket"}
            </Button>
          </CardBody>
        </Card>
      ) : null}

      {gated && (
        <Card className="border-mint/30">
          <CardBody className="space-y-4">
            <div className="flex items-center gap-2 text-mint text-sm font-medium">
              <Unlock className="h-4 w-4" /> Unlocked for you
            </div>

            <div className="space-y-2.5 text-sm">
              <div className="flex items-start gap-2.5">
                <CalendarDays className="h-4 w-4 text-muted mt-0.5" />
                <div>
                  <div className="font-medium">{formatDateTime(gated.startAt)}</div>
                  <div className="text-xs text-muted">exact start time</div>
                </div>
              </div>
              <div className="flex items-start gap-2.5">
                <MapPin className="h-4 w-4 text-muted mt-0.5" />
                <div className="min-w-0">
                  <div className="font-medium break-words">{gated.locationAddress}</div>
                  <button
                    className="text-xs text-accent inline-flex items-center gap-1 hover:underline"
                    onClick={() => {
                      void navigator.clipboard.writeText(gated.locationAddress);
                      toast.success("Address copied");
                    }}
                  >
                    <Copy className="h-3 w-3" /> copy address
                  </button>
                </div>
              </div>
            </div>

            <div>
              <div className="flex items-center gap-1.5 text-xs text-muted uppercase tracking-wide mb-2">
                <Users className="h-3.5 w-3.5" /> Going ({gated.participants.length})
              </div>
              <div className="flex flex-wrap gap-2">
                {gated.participants.map((p, i) => (
                  <div key={i} className="flex items-center gap-1.5 bg-elevated rounded-full pl-1 pr-2.5 py-1">
                    <Avatar size="sm" url={p.avatarUrl} name={displayNameOf(p)} />
                    <span className="text-xs">{displayNameOf(p)}</span>
                    {p.checkedIn && <span className="h-1.5 w-1.5 rounded-full bg-mint" title="Checked in" />}
                  </div>
                ))}
                {gated.participants.length === 0 && (
                  <span className="text-xs text-muted">No attendees yet — you could be first.</span>
                )}
              </div>
            </div>

            {myTicket && (
              <Button size="lg" variant="mint" onClick={() => setQrOpen(true)}>
                <QrCode className="h-4 w-4" /> Show my ticket QR
              </Button>
            )}
          </CardBody>
        </Card>
      )}

      {viewer.isHolder && !myTicket && (
        <p className="text-xs text-muted text-center">
          Ticket NFT detected in your wallet {shortAddress(wallet ?? "")} — QR available under My
          Tickets once synced.
        </p>
      )}

      <BuyTicketDialog open={buyOpen} onClose={() => setBuyOpen(false)} event={event} />
      {myTicket && (
        <TicketQrDialog
          open={qrOpen}
          onClose={() => setQrOpen(false)}
          eventId={event.id}
          eventTitle={event.title}
          nftMint={myTicket.nftMint}
        />
      )}
    </div>
  );
}
