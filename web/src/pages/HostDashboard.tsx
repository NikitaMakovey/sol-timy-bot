import { useState } from "react";
import { Link, useParams } from "react-router-dom";
import { useQuery } from "@tanstack/react-query";
import { ArrowLeft, Copy, ScanLine, Ticket as TicketIcon, Users, Wallet } from "lucide-react";
import { api } from "@/lib/api";
import type { DashboardResponse, EventDetailResponse } from "@/lib/types";
import { displayNameOf, formatDateTime, lamportsToSol, shortAddress, cn } from "@/lib/utils";
import { Card, CardBody } from "@/components/ui/card";
import { Badge } from "@/components/ui/badge";
import { Avatar } from "@/components/ui/avatar";
import { useToast } from "@/components/ui/toast";
import { ScannerPanel } from "@/components/ScannerPanel";
import { EscrowPanel } from "@/components/EscrowPanel";
import { useEventSale } from "@/lib/escrowClient";
import { saleRemaining } from "@/lib/escrow";

type Tab = "overview" | "orders" | "attendees" | "scanner";

const ORDER_TONE: Record<string, "default" | "accent" | "mint" | "warn" | "danger"> = {
  pending: "warn",
  paid: "accent",
  fulfilled: "mint",
  refund_due: "danger",
  failed: "danger",
};

export function HostDashboardPage() {
  const { id = "" } = useParams();
  const [tab, setTab] = useState<Tab>("overview");
  const toast = useToast();

  const { data: detail } = useQuery({
    queryKey: ["event", id, "host"],
    queryFn: () => api<EventDetailResponse>("GET", `/events/${id}`),
  });
  const { data, isLoading } = useQuery({
    queryKey: ["dashboard", id],
    queryFn: () => api<DashboardResponse>("GET", `/events/${id}/dashboard`),
    refetchInterval: tab === "scanner" ? 10_000 : 30_000,
  });

  const event = detail?.event;
  const isEscrow = event?.sellMode === "escrow";
  // Escrow stock lives on-chain (Sale PDA counters); treasury stock comes from the API.
  const { sale: escrowSale } = useEventSale(event?.id, event?.hostWallet, isEscrow);
  const inStock = isEscrow
    ? escrowSale.data
      ? saleRemaining(escrowSale.data)
      : "—"
    : (data?.inventory.available.length ?? "—");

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

      {tab === "overview" && event && isEscrow && <EscrowPanel event={event} />}

      {tab === "overview" && !isEscrow && (
        <div className="space-y-4">
          {data?.sellerWallet && (
            <Card>
              <CardBody className="space-y-2">
                <div className="flex items-center gap-2 text-sm font-medium">
                  <Wallet className="h-4 w-4 text-accent" /> Treasury (seller) wallet
                </div>
                <p className="text-xs text-muted leading-relaxed">
                  Deposit more collection NFTs to this address to add ticket inventory. Sales
                  transfer from here automatically.
                </p>
                <button
                  className="flex items-center gap-2 bg-elevated rounded-field px-3 py-2 w-full text-left"
                  onClick={() => {
                    void navigator.clipboard.writeText(data.sellerWallet ?? "");
                    toast.success("Treasury address copied");
                  }}
                >
                  <code className="text-[11px] text-ink/90 truncate flex-1">{data.sellerWallet}</code>
                  <Copy className="h-3.5 w-3.5 text-muted shrink-0" />
                </button>
              </CardBody>
            </Card>
          )}

          <div>
            <h3 className="text-xs text-muted uppercase tracking-wide mb-2">
              Unsold inventory {data && `(${data.inventory.available.length})`}
            </h3>
            {data?.inventory.error ? (
              <p className="text-xs text-danger">{data.inventory.error}</p>
            ) : isLoading ? (
              <div className="h-24 rounded-card bg-card border border-border animate-pulse" />
            ) : data?.inventory.available.length ? (
              <div className="grid grid-cols-2 gap-2.5">
                {data.inventory.available.map((a) => (
                  <Card key={a.id}>
                    <CardBody className="py-3 flex items-center gap-2.5">
                      {a.image ? (
                        <img src={a.image} alt="" className="h-9 w-9 rounded-lg object-cover" />
                      ) : (
                        <div className="h-9 w-9 rounded-lg bg-accent-soft flex items-center justify-center text-accent">
                          <TicketIcon className="h-4 w-4" />
                        </div>
                      )}
                      <div className="min-w-0">
                        <div className="text-xs font-medium truncate">{a.name}</div>
                        <div className="text-[10px] text-muted font-mono">{shortAddress(a.id)}</div>
                      </div>
                    </CardBody>
                  </Card>
                ))}
              </div>
            ) : (
              <p className="text-xs text-muted">
                No unsold tickets in the treasury — deposit collection NFTs to the address above.
              </p>
            )}
          </div>
        </div>
      )}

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
