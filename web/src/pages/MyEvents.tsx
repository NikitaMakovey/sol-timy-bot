import { Link } from "react-router-dom";
import { useQuery } from "@tanstack/react-query";
import { CalendarRange, Plus, Settings2 } from "lucide-react";
import { api } from "@/lib/api";
import { useAuth } from "@/lib/auth";
import type { EventTeaser } from "@/lib/types";
import { formatDay, lamportsToSol } from "@/lib/utils";
import { Button } from "@/components/ui/button";
import { Card, CardBody } from "@/components/ui/card";
import { Badge } from "@/components/ui/badge";

export function MyEventsPage() {
  const { wallet } = useAuth();
  const { data, isLoading } = useQuery({
    queryKey: ["myEvents"],
    queryFn: () => api<{ events: EventTeaser[] }>("GET", "/events/mine"),
    enabled: Boolean(wallet),
  });

  if (!wallet) {
    return <div className="text-center py-20 text-sm text-muted">Connect your wallet to see your events.</div>;
  }

  return (
    <div className="space-y-4 pb-10">
      <div className="flex items-center justify-between pt-2">
        <h1 className="text-2xl font-bold tracking-tight">My events</h1>
        <Link to="/create">
          <Button size="sm">
            <Plus className="h-4 w-4" /> New
          </Button>
        </Link>
      </div>

      {isLoading ? (
        <div className="h-24 rounded-card bg-card border border-border animate-pulse" />
      ) : data?.events.length ? (
        <div className="space-y-3">
          {data.events.map((e) => (
            <Card key={e.id}>
              <CardBody className="flex items-center gap-3">
                <div className="min-w-0 flex-1">
                  <div className="flex items-center gap-2">
                    <Link to={`/e/${e.id}`} className="font-semibold text-sm hover:underline truncate">
                      {e.title}
                    </Link>
                    <Badge tone={e.status === "published" ? "mint" : e.status === "draft" ? "warn" : "default"}>
                      {e.status}
                    </Badge>
                  </div>
                  <div className="text-xs text-muted mt-0.5">
                    {formatDay(e.startDay)} · {lamportsToSol(e.priceLamports)} · {e.soldCount ?? 0} sold
                  </div>
                </div>
                <Link to={`/e/${e.id}/manage`}>
                  <Button size="sm" variant="secondary">
                    <Settings2 className="h-3.5 w-3.5" /> Manage
                  </Button>
                </Link>
              </CardBody>
            </Card>
          ))}
        </div>
      ) : (
        <div className="text-center py-16 space-y-2">
          <CalendarRange className="h-8 w-8 text-muted mx-auto" />
          <p className="text-sm text-muted">You haven't hosted anything yet.</p>
          <Link to="/create" className="text-sm text-accent hover:underline">
            Create your first event
          </Link>
        </div>
      )}
    </div>
  );
}
