import { useState, type ReactNode } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { PublicKey } from "@solana/web3.js";
import {
  AlertTriangle,
  ArrowDownToLine,
  ArrowUpFromLine,
  Copy,
  Pause,
  Play,
  ShieldCheck,
  Ticket as TicketIcon,
} from "lucide-react";
import { api, ApiError } from "@/lib/api";
import { saleRemaining, type CoreAsset } from "@/lib/escrow";
import {
  EscrowTxError,
  escrowKeys,
  useAssetImage,
  useCoreAssets,
  useEscrow,
  useEventSale,
} from "@/lib/escrowClient";
import type { EventTeaser } from "@/lib/types";
import { lamportsToSol, shortAddress } from "@/lib/utils";
import { Card, CardBody } from "@/components/ui/card";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { FieldGroup, Input, Label } from "@/components/ui/field";
import { useToast } from "@/components/ui/toast";

function errorText(e: unknown, fallback: string): string {
  if (e instanceof ApiError || e instanceof EscrowTxError) return e.message;
  return e instanceof Error && e.message ? e.message : fallback;
}

/**
 * Host controls for a non-custodial escrow event (contract §1): open the
 * on-chain sale, deposit / withdraw ticket NFTs, pause sales. Everything is
 * read from and signed against the chain; the server only learns the Sale PDA.
 */
export function EscrowPanel({ event }: { event: EventTeaser }) {
  const toast = useToast();
  const queryClient = useQueryClient();
  const escrow = useEscrow();
  const { salePda, sale: saleQ, error: saleError } = useEventSale(event.id, event.hostWallet);
  const sale = saleQ.data ?? null;
  const host = escrow.address ? new PublicKey(escrow.address) : null;
  const isHostWallet = escrow.address === event.hostWallet;

  const walletAssets = useCoreAssets(isHostWallet ? host : null, event.collectionAddress);
  const escrowAssets = useCoreAssets(sale ? salePda : null, event.collectionAddress);

  /** what is in flight: "setup" | "pause" | "price" | "all" | <asset id> */
  const [busy, setBusy] = useState<string | null>(null);
  // A free sale must cap tickets per wallet (program error FreeSaleNeedsLimit).
  const [maxPerWallet, setMaxPerWallet] = useState(event.priceLamports === 0 ? "1" : "0");

  const refresh = () => {
    void queryClient.invalidateQueries({ queryKey: escrowKeys.all });
    void queryClient.invalidateQueries({ queryKey: ["dashboard", event.id] });
    void queryClient.invalidateQueries({ queryKey: ["event", event.id] });
  };

  const run = async (key: string, action: () => Promise<string>, fallback: string) => {
    setBusy(key);
    try {
      toast.success(await action());
    } catch (e) {
      toast.error(errorText(e, fallback));
    } finally {
      setBusy(null);
      refresh();
    }
  };

  const setup = () =>
    run(
      "setup",
      async () => {
        const max = Number(maxPerWallet);
        if (!Number.isInteger(max) || max < 0 || max > 65535) throw new Error("Max per wallet must be 0–65535");
        if (event.priceLamports === 0 && max < 1) {
          throw new Error("Free sales need a per-wallet limit of at least 1");
        }
        const { sale: pda, created } = await escrow.ensureSale({
          serverEventId: event.id,
          collection: event.collectionAddress,
          priceLamports: BigInt(event.priceLamports),
          maxPerWallet: max,
          payout: event.hostWallet,
        });
        if (event.escrowSale && event.escrowSale !== pda.toBase58()) {
          throw new Error("Server and app disagree on the Sale address (escrow program id mismatch).");
        }
        if (event.status === "draft") await api("PATCH", `/events/${event.id}`, { status: "published" });
        return created ? "On-chain sale opened — event is live" : "Event published";
      },
      "Could not open the sale",
    );

  const serverMismatch = Boolean(event.escrowSale && salePda && event.escrowSale !== salePda.toBase58());
  const priceMismatch = sale && sale.priceLamports !== BigInt(event.priceLamports);

  if (!isHostWallet) {
    return (
      <Notice tone="warn">
        Connect the host wallet {shortAddress(event.hostWallet)} to manage the escrow sale.
      </Notice>
    );
  }
  if (saleError) {
    return <Notice tone="danger">Could not read the escrow sale: {errorText(saleError, "RPC error")}</Notice>;
  }
  if (saleQ.isLoading || !salePda) {
    return <div className="h-28 rounded-card bg-card border border-border animate-pulse" />;
  }
  if (serverMismatch) {
    return (
      <Notice tone="danger">
        The server's Sale address ({shortAddress(event.escrowSale)}) differs from this app's (
        {shortAddress(salePda.toBase58())}). The app and server use different escrow program ids —
        check VITE_ESCROW_PROGRAM_ID / ESCROW_PROGRAM_ID.
      </Notice>
    );
  }

  if (!sale) {
    return (
      <Card className="border-accent/40">
        <CardBody className="space-y-3">
          <div className="flex items-center gap-2 text-sm font-medium">
            <ShieldCheck className="h-4 w-4 text-accent" /> Open the on-chain sale
          </div>
          <p className="text-xs text-muted leading-relaxed">
            Sign one transaction to create the escrow sale at {lamportsToSol(event.priceLamports)} per
            ticket. Payments go straight to your wallet; SolTimy never holds your NFTs.
          </p>
          <FieldGroup>
            <Label htmlFor="maxPerWallet">
              Max tickets per wallet {event.priceLamports === 0 ? "(required for free sales)" : "(0 = unlimited)"}
            </Label>
            <Input
              id="maxPerWallet"
              type="number"
              min={event.priceLamports === 0 ? 1 : 0}
              max={65535}
              value={maxPerWallet}
              onChange={(e) => setMaxPerWallet(e.target.value)}
            />
          </FieldGroup>
          <Button size="lg" loading={busy === "setup"} onClick={() => void setup()}>
            Open sale
          </Button>
        </CardBody>
      </Card>
    );
  }

  const deposit = (ids: string[], key: string) =>
    run(
      key,
      async () => {
        await escrow.deposit(sale, ids);
        return ids.length === 1 ? "Ticket deposited to escrow" : `${ids.length} tickets deposited to escrow`;
      },
      "Deposit failed",
    );
  const withdraw = (id: string) =>
    run(
      id,
      async () => {
        await escrow.withdraw(sale, id);
        return "Ticket withdrawn to your wallet";
      },
      "Withdraw failed",
    );
  const togglePause = () =>
    run(
      "pause",
      async () => {
        await escrow.setPaused(sale.address, !sale.paused);
        return sale.paused ? "Sales resumed" : "Sales paused";
      },
      "Could not update the sale",
    );
  const syncPrice = () =>
    run(
      "price",
      async () => {
        await escrow.updateSale(sale.address, { priceLamports: BigInt(event.priceLamports) });
        return `On-chain price set to ${lamportsToSol(event.priceLamports)}`;
      },
      "Could not update the price",
    );

  const walletList = walletAssets.data ?? [];
  const escrowList = escrowAssets.data ?? [];

  return (
    <div className="space-y-4">
      {event.status === "draft" && (
        <Card className="border-accent/40">
          <CardBody className="flex items-center gap-3">
            <p className="text-xs text-muted leading-relaxed flex-1">
              The sale is open on-chain but the event is still a draft. Publish it so buyers can find it.
            </p>
            <Button size="sm" loading={busy === "setup"} disabled={busy !== null} onClick={() => void setup()}>
              Publish
            </Button>
          </CardBody>
        </Card>
      )}

      <Card>
        <CardBody className="space-y-3">
          <div className="flex items-center justify-between gap-2">
            <div className="flex items-center gap-2 text-sm font-medium">
              <ShieldCheck className="h-4 w-4 text-mint" /> Escrow sale
            </div>
            <Badge tone={sale.paused ? "warn" : "mint"}>{sale.paused ? "paused" : "selling"}</Badge>
          </div>

          <div className="grid grid-cols-4 gap-2 text-center">
            {[
              ["In escrow", saleRemaining(sale)],
              ["Listed", sale.listed],
              ["Sold", sale.sold],
              ["Withdrawn", sale.withdrawn],
            ].map(([label, value]) => (
              <div key={label} className="bg-elevated rounded-field py-2">
                <div className="text-base font-bold">{value}</div>
                <div className="text-[10px] text-muted">{label}</div>
              </div>
            ))}
          </div>

          <div className="text-xs text-muted space-y-1">
            <div className="flex justify-between">
              <span>Price</span>
              <span className="text-ink">{lamportsToSol(sale.priceLamports)}</span>
            </div>
            <div className="flex justify-between">
              <span>Per wallet</span>
              <span className="text-ink">{sale.maxPerWallet === 0 ? "unlimited" : sale.maxPerWallet}</span>
            </div>
            <div className="flex justify-between">
              <span>Payout</span>
              <span className="text-ink font-mono">{shortAddress(sale.payout.toBase58())}</span>
            </div>
          </div>

          <button
            className="flex items-center gap-2 bg-elevated rounded-field px-3 py-2 w-full text-left"
            onClick={() => {
              void navigator.clipboard.writeText(sale.address.toBase58());
              toast.success("Sale address copied");
            }}
          >
            <code className="text-[11px] text-ink/90 truncate flex-1">{sale.address.toBase58()}</code>
            <Copy className="h-3.5 w-3.5 text-muted shrink-0" />
          </button>

          {priceMismatch && (
            <Notice tone="warn">
              On-chain price ({lamportsToSol(sale.priceLamports)}) differs from the event price (
              {lamportsToSol(event.priceLamports)}). Buyers pay the on-chain price.{" "}
              <button
                className="underline font-medium disabled:opacity-50"
                disabled={busy !== null}
                onClick={() => void syncPrice()}
              >
                {busy === "price" ? "Updating…" : "Use event price"}
              </button>
            </Notice>
          )}

          <Button
            variant={sale.paused ? "mint" : "secondary"}
            size="lg"
            loading={busy === "pause"}
            disabled={busy !== null && busy !== "pause"}
            onClick={() => void togglePause()}
          >
            {sale.paused ? <Play className="h-4 w-4" /> : <Pause className="h-4 w-4" />}
            {sale.paused ? "Resume sales" : "Pause sales"}
          </Button>
        </CardBody>
      </Card>

      <AssetSection
        title={`In escrow (${escrowList.length})`}
        loading={escrowAssets.isLoading}
        error={escrowAssets.error}
        empty="No tickets in escrow yet — deposit some from your wallet below."
        assets={escrowList}
        action={(a) => (
          <Button
            size="sm"
            variant="ghost"
            loading={busy === a.id}
            disabled={busy !== null && busy !== a.id}
            onClick={() => void withdraw(a.id)}
            aria-label={`Withdraw ${a.name}`}
          >
            <ArrowUpFromLine className="h-3.5 w-3.5" /> Withdraw
          </Button>
        )}
      />

      <AssetSection
        title={`In your wallet (${walletList.length})`}
        loading={walletAssets.isLoading}
        error={walletAssets.error}
        empty="No assets of this collection in your wallet."
        assets={walletList}
        headerAction={
          walletList.length > 1 ? (
            <Button
              size="sm"
              variant="secondary"
              loading={busy === "all"}
              disabled={busy !== null && busy !== "all"}
              onClick={() => void deposit(walletList.map((a) => a.id), "all")}
            >
              <ArrowDownToLine className="h-3.5 w-3.5" /> Deposit all
            </Button>
          ) : null
        }
        action={(a) => (
          <Button
            size="sm"
            variant="ghost"
            loading={busy === a.id}
            disabled={busy !== null && busy !== a.id}
            onClick={() => void deposit([a.id], a.id)}
            aria-label={`Deposit ${a.name}`}
          >
            <ArrowDownToLine className="h-3.5 w-3.5" /> Deposit
          </Button>
        )}
      />
    </div>
  );
}

function AssetSection(props: {
  title: string;
  loading: boolean;
  error: unknown;
  empty: string;
  assets: CoreAsset[];
  action: (a: CoreAsset) => ReactNode;
  headerAction?: ReactNode;
}) {
  return (
    <section>
      <div className="flex items-center justify-between mb-2 min-h-8">
        <h3 className="text-xs text-muted uppercase tracking-wide">{props.title}</h3>
        {props.headerAction}
      </div>
      {props.error ? (
        <p className="text-xs text-danger">{errorText(props.error, "Could not load assets from the chain")}</p>
      ) : props.loading ? (
        <div className="h-16 rounded-card bg-card border border-border animate-pulse" />
      ) : props.assets.length ? (
        <div className="space-y-2">
          {props.assets.map((a) => (
            <Card key={a.id}>
              <CardBody className="py-2.5 flex items-center gap-2.5">
                <AssetThumb uri={a.uri} />
                <div className="min-w-0 flex-1">
                  <div className="text-xs font-medium truncate">{a.name}</div>
                  <div className="text-[10px] text-muted font-mono">{shortAddress(a.id)}</div>
                </div>
                {props.action(a)}
              </CardBody>
            </Card>
          ))}
        </div>
      ) : (
        <p className="text-xs text-muted">{props.empty}</p>
      )}
    </section>
  );
}

function AssetThumb({ uri }: { uri: string }) {
  const { data: image } = useAssetImage(uri);
  return image ? (
    <img src={image} alt="" className="h-9 w-9 rounded-lg object-cover shrink-0" />
  ) : (
    <div className="h-9 w-9 rounded-lg bg-accent-soft flex items-center justify-center text-accent shrink-0">
      <TicketIcon className="h-4 w-4" />
    </div>
  );
}

function Notice({ tone, children }: { tone: "warn" | "danger"; children: ReactNode }) {
  return (
    <div
      className={
        tone === "warn"
          ? "flex gap-2 rounded-field border border-warn/30 bg-warn/10 p-3 text-xs text-warn"
          : "flex gap-2 rounded-field border border-danger/30 bg-danger/10 p-3 text-xs text-danger"
      }
    >
      <AlertTriangle className="h-3.5 w-3.5 shrink-0 mt-0.5" />
      <div className="leading-relaxed">{children}</div>
    </div>
  );
}
