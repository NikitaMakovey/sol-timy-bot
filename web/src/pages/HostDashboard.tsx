import { useState } from "react";
import { Link, useParams } from "react-router-dom";
import { useQuery } from "@tanstack/react-query";
import { ArrowLeft, ScanLine, Ticket as TicketIcon, Users } from "lucide-react";
import { api } from "@/lib/api";
import type { DashboardResponse, EventDetailResponse } from "@/lib/types";
import { displayNameOf, formatDateTime, lamportsToSol, shortAddress, cn } from "@/lib/utils";
import { Card, CardBody } from "@/components/ui/card";
import { Badge } from "@/components/ui/badge";
import { Avatar } from "@/components/ui/avatar";
import { ScannerPanel } from "@/components/ScannerPanel";
import { EscrowPanel } from "@/components/EscrowPanel";
import { useEventSale } from "@/lib/escrowClient";
import { saleRemaining } from "@/lib/escrow";

type Tab = "overview" | "orders" | "attendees" | "scanner";

const ORDER_TONE: Record<string, "default" | "accent" | "mint" | "warn" | "danger"> = {
  pending: "warn",
  fulfilled: "mint",
  failed: "danger",
};

export function HostDashboardPage() {
  const { id = "" } = useParams();
  const [tab, setTab] = useState<Tab>("overview");

  const { data: detail } = useQuery({
    queryKey: ["event", id, "host"],
    queryFn: () => api<EventDetailResponse>("GET", `/events/${id}`),
  });
  const { data } = useQuery({
    queryKey: ["dashboard", id],
    queryFn: () => api<DashboardResponse>("GET", `/events/${id}/dashboard`),
    refetchInterval: tab === "scanner" ? 10_000 : 30_000,
  });

  const event = detail?.event;
  // Stock lives on-chain: the Sale PDA's listed − sold − withdrawn counters.
  const { sale: escrowSale } = useEventSale(event?.id, event?.hostWallet);
  const inStock = escrowSale.data ? saleRemaining(escrowSale.data) : "—";

  return (
    <div className="space-y-4 pb-10">
      <div className="pt-2">
        <Link to={`/e/${id}`} className="inline-flex items-center gap-1.5 text-xs text-muted hover:text-ink">
          <ArrowLeft className="h-3.5 w-3.5" /> back to event
        </Link>
        <h1 className="text-xl font-bold mt-1">{event?.title ?? "Manage event"}</h1>
        {event && (
          <div className="text-xs text-muted mt-0.5">
            {detail?.gated ? formatDateTime(detail.gated.startAt) : event.startDay} ·{" "}
            {lamportsToSol(event.priceLamports)}
            {event.status === "draft" && <Badge tone="warn" className="ml-2">draft</Badge>}
          </div>
        )}
      </div>

      <div className="grid grid-cols-3 gap-2.5">
        {[
          { label: "In stock", value: inStock, icon: TicketIcon },
          { label: "Sold", value: data?.soldCount ?? "—", icon: Users },
          { label: "Checked in", value: data?.checkedInCount ?? "—", icon: ScanLine },
        ].map(({ label, value, icon: Icon }) => (
          <Card key={label}>
            <CardBody className="py-3 text-center">
              <Icon className="h-4 w-4 text-muted mx-auto mb-1" />
              <div className="text-xl font-bold">{value}</div>
              <div className="text-[11px] text-muted">{label}</div>
            </CardBody>
          </Card>
        ))}
      </div>

      <div className="flex gap-1 bg-card border border-border rounded-field p-1">
        {(["overview", "orders", "attendees", "scanner"] as Tab[]).map((t) => (
          <button
            key={t}
            onClick={() => setTab(t)}
            className={cn(
              "flex-1 py-2 text-xs font-medium rounded-lg capitalize transition-colors",
              tab === t ? "bg-accent text-white" : "text-muted hover:text-ink",
            )}
          >
            {t}
          </button>
        ))}
      </div>

      {tab === "overview" && event && <EscrowPanel event={event} />}

      {tab === "orders" &&
        (data?.orders.length ? (
          <div className="space-y-2.5">
            {data.orders.map((o) => (
              <Card key={o.id}>
                <CardBody className="py-3 flex items-center gap-3">
                  <Avatar url={o.buyer?.avatarUrl} name={displayNameOf(o.buyer)} />
                  <div className="min-w-0 flex-1">
                    <div className="text-sm font-medium truncate">{displayNameOf(o.buyer)}</div>
                    <div className="text-[11px] text-muted">
                      {new Date(o.createdAt).toLocaleString()} · {lamportsToSol(o.priceLamports)}
                      {o.failReason && <span className="text-danger"> · {o.failReason}</span>}
                    </div>
                  </div>
                  <Badge tone={ORDER_TONE[o.status] ?? "default"}>{o.status}</Badge>
                </CardBody>
              </Card>
            ))}
          </div>
        ) : (
          <p className="text-center text-xs text-muted py-10">No orders yet.</p>
        ))}

      {tab === "attendees" &&
        (data?.tickets.length ? (
          <div className="space-y-2.5">
            {data.tickets.map((t) => (
              <Card key={t.nftMint}>
                <CardBody className="py-3 flex items-center gap-3">
                  <Avatar url={t.holder?.avatarUrl} name={displayNameOf(t.holder)} />
                  <div className="min-w-0 flex-1">
                    <div className="text-sm font-medium truncate">{displayNameOf(t.holder)}</div>
                    <div className="text-[11px] text-muted font-mono">{shortAddress(t.nftMint, 6)}</div>
                  </div>
                  {t.checkedInAt ? (
                    <Badge tone="mint">checked in</Badge>
                  ) : (
                    <Badge>not arrived</Badge>
                  )}
                </CardBody>
              </Card>
            ))}
          </div>
        ) : (
          <p className="text-center text-xs text-muted py-10">No tickets sold yet.</p>
        ))}

      {tab === "scanner" && <ScannerPanel eventId={id} />}
    </div>
  );
}
