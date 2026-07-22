import { cn } from "@/lib/utils";
import { assetUrl } from "@/lib/config";

interface AvatarProps {
  url?: string | null;
  name: string;
  size?: "sm" | "md" | "lg";
  className?: string;
}

const sizes = { sm: "h-6 w-6 text-[10px]", md: "h-9 w-9 text-xs", lg: "h-16 w-16 text-xl" };

/** Deterministic hue from the name so wallets without avatars stay recognizable. */
function hueOf(s: string): number {
  let h = 0;
  for (let i = 0; i < s.length; i++) h = (h * 31 + s.charCodeAt(i)) % 360;
  return h;
}

export function Avatar({ url, name, size = "md", className }: AvatarProps) {
  const src = assetUrl(url);
  if (src) {
    return (
      <img
        src={src}
        alt={name}
        className={cn("rounded-full object-cover shrink-0", sizes[size], className)}
      />
    );
  }
  return (
    <div
      className={cn(
        "rounded-full flex items-center justify-center font-semibold text-white shrink-0",
        sizes[size],
        className,
      )}
      style={{ background: `hsl(${hueOf(name)} 55% 45%)` }}
    >
      {name.slice(0, 1).toUpperCase()}
    </div>
  );
}
