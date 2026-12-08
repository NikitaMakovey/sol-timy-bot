import { clsx, type ClassValue } from "clsx";

export function cn(...inputs: ClassValue[]): string {
  return clsx(inputs);
}

export function shortAddress(addr: string | null | undefined, chars = 4): string {
  if (!addr) return "";
  return `${addr.slice(0, chars)}…${addr.slice(-chars)}`;
}

export function lamportsToSol(lamports: number | bigint): string {
  if (Number(lamports) === 0) return "Free";
  const sol = Number(lamports) / 1_000_000_000;
  return `${sol.toLocaleString(undefined, { maximumFractionDigits: 4 })} SOL`;
}

/**
 * Parse a user-entered SOL amount ("1", "0.25", "1,5") into lamports exactly
 * (string arithmetic, no float rounding). Throws on invalid input.
 */
export function solToLamports(input: string): bigint {
  const s = input.trim().replace(",", ".");
  const m = /^(\d+)(?:\.(\d{0,9}))?$/.exec(s);
  if (!m) throw new Error("Enter a SOL amount like 0.5 (max 9 decimals)");
  return BigInt(m[1]) * 1_000_000_000n + BigInt((m[2] ?? "").padEnd(9, "0") || "0");
}

export function formatDay(isoDay: string): string {
  const d = new Date(`${isoDay}T00:00:00`);
  return d.toLocaleDateString(undefined, { weekday: "short", month: "short", day: "numeric" });
}

export function formatDateTime(iso: string): string {
  return new Date(iso).toLocaleString(undefined, {
    weekday: "short",
    month: "short",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
  });
}

export function formatDuration(minutes: number): string {
  if (minutes < 60) return `${minutes} min`;
  const h = Math.floor(minutes / 60);
  const m = minutes % 60;
  return m ? `${h}h ${m}m` : `${h}h`;
}

export function displayNameOf(u: { displayName: string | null; wallet: string } | null | undefined): string {
  if (!u) return "Unknown";
  return u.displayName || shortAddress(u.wallet);
}
