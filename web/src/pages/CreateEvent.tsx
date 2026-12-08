import { useState, type FormEvent } from "react";
import { useNavigate } from "react-router-dom";
import { ImagePlus, Info } from "lucide-react";
import { PublicKey } from "@solana/web3.js";
import { api, ApiError, uploadImage } from "@/lib/api";
import { useAuth } from "@/lib/auth";
import { assetUrl } from "@/lib/config";
import { EscrowTxError, assertHostControlsCollection, useEscrow } from "@/lib/escrowClient";
import { solToLamports } from "@/lib/utils";
import type { EventEscrowInfo, EventTeaser } from "@/lib/types";
import { Button } from "@/components/ui/button";
import { Card, CardBody } from "@/components/ui/card";
import { FieldGroup, Input, Label, Select, Textarea } from "@/components/ui/field";
import { useToast } from "@/components/ui/toast";

function errorText(e: unknown, fallback: string): string {
  if (e instanceof ApiError || e instanceof EscrowTxError) return e.message;
  return e instanceof Error && e.message ? e.message : fallback;
}

export function CreateEventPage() {
  const { wallet } = useAuth();
  const navigate = useNavigate();
  const toast = useToast();
  const escrow = useEscrow();
  const [bannerUrl, setBannerUrl] = useState<string | null>(null);
  const [uploading, setUploading] = useState(false);
  const [phase, setPhase] = useState<string | null>(null);
  const submitting = phase !== null;

  if (!wallet) {
    return (
      <div className="text-center py-20 text-sm text-muted">Connect your wallet to host an event.</div>
    );
  }

  const onBanner = async (file: File | undefined) => {
    if (!file) return;
    setUploading(true);
    try {
      setBannerUrl(await uploadImage(file));
    } catch (e) {
      toast.error(e instanceof ApiError ? e.message : "Upload failed");
    } finally {
      setUploading(false);
    }
  };

  const onSubmit = async (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    const f = new FormData(e.currentTarget);
    const startLocal = String(f.get("startAt") ?? "");
    if (!startLocal) {
      toast.error("Pick a start date and time");
      return;
    }
    let priceLamports: bigint;
    try {
      priceLamports = solToLamports(String(f.get("priceSol") ?? "0") || "0");
    } catch (err) {
      toast.error(errorText(err, "Invalid price"));
      return;
    }
    const maxPerWallet = Number(f.get("maxPerWallet") ?? 0);
    const collectionAddress = String(f.get("collectionAddress") ?? "").trim();

    // Fail fast, before anything is written: the program enforces the same rules.
    if (priceLamports === 0n && !(maxPerWallet >= 1)) {
      toast.error("Free sales need a max-tickets-per-wallet limit of at least 1");
      return;
    }
    if (escrow.address !== wallet) {
      toast.error("Connect the wallet you signed in with to sign the on-chain sale");
      return;
    }
    try {
      setPhase("Checking collection on-chain…");
      await assertHostControlsCollection(new PublicKey(wallet), new PublicKey(collectionAddress));
    } catch (err) {
      setPhase(null);
      toast.error(errorText(err, "Invalid collection address"));
      return;
    }

    let created: EventTeaser;
    let serverSale: string;
    try {
      setPhase("Verifying collection on-chain…");
      const res = await api<{
        event: EventTeaser;
        collection: { name: string };
        escrow: EventEscrowInfo;
      }>("POST", "/events", {
        title: f.get("title"),
        description: f.get("description") ?? "",
        bannerUrl,
        startAt: new Date(startLocal).toISOString(),
        durationMinutes: Number(f.get("durationMinutes")),
        locationName: f.get("locationName"),
        locationAddress: f.get("locationAddress"),
        collectionAddress,
        priceLamports: Number(priceLamports),
        payoutWallet: wallet,
        // The event goes live only once its Sale PDA exists on-chain.
        status: "draft",
      });
      created = res.event;
      serverSale = res.escrow.sale;
    } catch (err) {
      toast.error(errorText(err, "Could not create the event"));
      setPhase(null);
      return;
    }

    try {
      setPhase("Approve the escrow sale in your wallet…");
      const { sale } = await escrow.ensureSale({
        serverEventId: created.id,
        collection: collectionAddress,
        priceLamports,
        maxPerWallet,
        payout: wallet,
      });
      // The server derives the same PDA from Event.id; disagreement means the
      // app and server are configured with different escrow program ids.
      if (serverSale !== sale.toBase58()) {
        throw new Error(`Server expects sale ${serverSale}, wallet signed ${sale.toBase58()} — escrow program id mismatch.`);
      }
      setPhase("Publishing…");
      await api("PATCH", `/events/${created.id}`, { status: "published" });
      toast.success("Escrow sale is live — deposit your ticket NFTs to start selling");
    } catch (err) {
      toast.error(`Event saved as a draft. ${errorText(err, "On-chain setup failed")} Finish it from the dashboard.`);
    } finally {
      setPhase(null);
    }
    navigate(`/e/${created.id}/manage`);
  };

  return (
    <div className="pb-10">
      <h1 className="text-2xl font-bold tracking-tight pt-2 mb-4">Create event</h1>
      <form onSubmit={onSubmit} className="space-y-4">
        <label className="block cursor-pointer">
          <div className="h-40 rounded-card border-2 border-dashed border-border bg-card hover:border-accent/60 transition-colors overflow-hidden flex items-center justify-center">
            {bannerUrl ? (
              <img src={assetUrl(bannerUrl) ?? undefined} alt="" className="h-full w-full object-cover" />
            ) : (
              <div className="text-center text-muted text-sm">
                <ImagePlus className="h-6 w-6 mx-auto mb-1.5" />
                {uploading ? "Uploading…" : "Add a banner"}
              </div>
            )}
          </div>
          <input
            type="file"
            accept="image/png,image/jpeg,image/webp,image/gif"
            className="hidden"
            onChange={(e) => void onBanner(e.target.files?.[0])}
          />
        </label>

        <FieldGroup>
          <Label htmlFor="title">Title</Label>
          <Input id="title" name="title" required maxLength={120} placeholder="Solana Builders Meetup" />
        </FieldGroup>

        <FieldGroup>
          <Label htmlFor="description">Description</Label>
          <Textarea id="description" name="description" placeholder="What's happening?" />
        </FieldGroup>

        <div className="grid grid-cols-2 gap-3">
          <FieldGroup>
            <Label htmlFor="startAt">Starts</Label>
            <Input id="startAt" name="startAt" type="datetime-local" required />
          </FieldGroup>
          <FieldGroup>
            <Label htmlFor="durationMinutes">Duration</Label>
            <Select id="durationMinutes" name="durationMinutes" defaultValue="120">
              <option value="60">1 hour</option>
              <option value="90">1.5 hours</option>
              <option value="120">2 hours</option>
              <option value="180">3 hours</option>
              <option value="240">4 hours</option>
              <option value="480">All day</option>
            </Select>
          </FieldGroup>
        </div>

        <div className="grid grid-cols-2 gap-3">
          <FieldGroup>
            <Label htmlFor="locationName">Location (public)</Label>
            <Input id="locationName" name="locationName" required placeholder="Lisbon" />
          </FieldGroup>
          <FieldGroup>
            <Label htmlFor="locationAddress">Address (holders only)</Label>
            <Input id="locationAddress" name="locationAddress" required placeholder="Rua X 42" />
          </FieldGroup>
        </div>

        <FieldGroup>
          <Label htmlFor="priceSol">Ticket price (SOL)</Label>
          <Input
            id="priceSol"
            name="priceSol"
            inputMode="decimal"
            defaultValue="0"
            pattern={"\\d+([.,]\\d{0,9})?"}
            title="SOL amount, up to 9 decimals"
            placeholder="0 = free"
          />
        </FieldGroup>

        <FieldGroup>
          <Label htmlFor="maxPerWallet">Max tickets per wallet</Label>
          <Input id="maxPerWallet" name="maxPerWallet" type="number" min={0} max={65535} defaultValue="0" />
          <p className="text-[11px] text-muted">
            0 = unlimited (free events need at least 1). Enforced on-chain by the escrow program.
          </p>
        </FieldGroup>

        <Card className="border-accent/30">
          <CardBody className="space-y-2">
            <FieldGroup>
              <Label htmlFor="collectionAddress">NFT collection address (your ticket inventory)</Label>
              <Input
                id="collectionAddress"
                name="collectionAddress"
                required
                placeholder="Metaplex Core collection you own"
                className="font-mono text-xs"
              />
            </FieldGroup>
            <p className="text-xs text-muted flex gap-1.5 leading-relaxed">
              <Info className="h-3.5 w-3.5 shrink-0 mt-0.5" />
              SolTimy never mints or holds your NFTs. Needs a Metaplex Core collection whose update
              authority is your wallet. After creation you sign one transaction to open the on-chain
              escrow sale, then deposit tickets from the dashboard — you can withdraw them any time.
            </p>
          </CardBody>
        </Card>

        <Button size="lg" type="submit" loading={submitting}>
          {phase ?? "Create event"}
        </Button>
      </form>
    </div>
  );
}
