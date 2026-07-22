import { useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { Search, Sparkles } from "lucide-react";
import { api } from "@/lib/api";
import type { EventTeaser } from "@/lib/types";
import { Input } from "@/components/ui/field";
import { EventCard } from "@/components/EventCard";

export function HomePage() {
  const [q, setQ] = useState("");
  const { data, isLoading } = useQuery({
    queryKey: ["events", q],
    queryFn: () => api<{ events: EventTeaser[] }>("GET", `/events${q ? `?q=${encodeURIComponent(q)}` : ""}`),
  });

  return (
    <div className="space-y-5">
      <div className="pt-2">
        <h1 className="text-2xl font-bold tracking-tight flex items-center gap-2">
          Discover events <Sparkles className="h-5 w-5 text-mint" />
        </h1>
        <p className="text-sm text-muted mt-1">
          Every ticket is an NFT on Solana — own it, trade it, flash it at the door.
        </p>
      </div>

      <div className="relative">
        <Search className="absolute left-3.5 top-1/2 -translate-y-1/2 h-4 w-4 text-muted" />
        <Input
          value={q}
          onChange={(e) => setQ(e.target.value)}
          placeholder="Search events"
          className="pl-10"
        />
      </div>

      {isLoading ? (
        <div className="space-y-4">
          {[0, 1].map((i) => (
            <div key={i} className="h-56 rounded-card bg-card border border-border animate-pulse" />
          ))}
        </div>
      ) : data?.events.length ? (
        <div className="grid gap-4 sm:grid-cols-2">
          {data.events.map((e) => (
            <EventCard key={e.id} event={e} />
          ))}
        </div>
      ) : (
        <div className="text-center py-16 text-muted text-sm">
          No events yet — be the first to host one.
        </div>
      )}
    </div>
  );
}
