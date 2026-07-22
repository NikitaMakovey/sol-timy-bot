import { Link } from "react-router-dom";
import { CalendarDays, MapPin, Clock } from "lucide-react";
import type { EventTeaser } from "@/lib/types";
import { assetUrl } from "@/lib/config";
import { displayNameOf, formatDay, formatDuration, lamportsToSol } from "@/lib/utils";
import { Card } from "@/components/ui/card";
import { Badge } from "@/components/ui/badge";
import { Avatar } from "@/components/ui/avatar";

export function EventCard({ event }: { event: EventTeaser }) {
  const banner = assetUrl(event.bannerUrl);
  return (
    <Link to={`/e/${event.id}`} className="block group">
      <Card className="overflow-hidden transition-all group-hover:border-accent/50 group-active:scale-[0.99]">
        <div className="relative h-40 bg-elevated">
          {banner ? (
            <img src={banner} alt="" className="h-full w-full object-cover" />
          ) : (
            <div
              className="h-full w-full flex items-center justify-center text-4xl font-black text-white/20"
              style={{
                background: "linear-gradient(135deg, #8b5cff33 0%, #14f19522 100%)",
              }}
            >
              {event.title.slice(0, 1)}
            </div>
          )}
          <div className="absolute top-2.5 right-2.5">
            <Badge tone={event.priceLamports === 0 ? "mint" : "accent"} className="backdrop-blur bg-black/50">
              {lamportsToSol(event.priceLamports)}
            </Badge>
          </div>
        </div>
        <div className="p-4 space-y-2.5">
          <h3 className="font-semibold text-[15px] leading-snug">{event.title}</h3>
          <div className="flex flex-wrap gap-x-4 gap-y-1.5 text-xs text-muted">
            <span className="flex items-center gap-1.5">
              <CalendarDays className="h-3.5 w-3.5" /> {formatDay(event.startDay)}
            </span>
            <span className="flex items-center gap-1.5">
              <Clock className="h-3.5 w-3.5" /> {formatDuration(event.durationMinutes)}
            </span>
            <span className="flex items-center gap-1.5">
              <MapPin className="h-3.5 w-3.5" /> {event.locationName}
            </span>
          </div>
          {event.host && (
            <div className="flex items-center gap-2 pt-1 text-xs text-muted">
              <Avatar size="sm" url={event.host.avatarUrl} name={displayNameOf(event.host)} />
              hosted by <span className="text-ink/80">{displayNameOf(event.host)}</span>
            </div>
          )}
        </div>
      </Card>
    </Link>
  );
}
