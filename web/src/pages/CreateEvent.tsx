import { useState, type FormEvent } from "react";
import { useNavigate } from "react-router-dom";
import { ImagePlus, Info } from "lucide-react";
import { api, ApiError, uploadImage } from "@/lib/api";
import { useAuth } from "@/lib/auth";
import { assetUrl } from "@/lib/config";
import type { EventTeaser } from "@/lib/types";
import { Button } from "@/components/ui/button";
import { Card, CardBody } from "@/components/ui/card";
import { FieldGroup, Input, Label, Select, Textarea } from "@/components/ui/field";
import { useToast } from "@/components/ui/toast";

export function CreateEventPage() {
  const { wallet } = useAuth();
  const navigate = useNavigate();
  const toast = useToast();
  const [bannerUrl, setBannerUrl] = useState<string | null>(null);
  const [uploading, setUploading] = useState(false);
  const [submitting, setSubmitting] = useState(false);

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
    setSubmitting(true);
    try {
      const res = await api<{ event: EventTeaser; collection: { name: string } }>("POST", "/events", {
        title: f.get("title"),
        description: f.get("description") ?? "",
        bannerUrl,
        startAt: new Date(startLocal).toISOString(),
        durationMinutes: Number(f.get("durationMinutes")),
        locationName: f.get("locationName"),
        locationAddress: f.get("locationAddress"),
        collectionAddress: String(f.get("collectionAddress") ?? "").trim(),
        sellMode: "treasury",
        status: "published",
      });
      toast.success(`Collection "${res.collection.name}" verified — event is live`);
      navigate(`/e/${res.event.id}`);
    } catch (err) {
      toast.error(err instanceof ApiError ? err.message : "Could not create the event");
    } finally {
      setSubmitting(false);
    }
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

        <Card className="border-accent/30">
          <CardBody className="space-y-2">
            <FieldGroup>
              <Label htmlFor="collectionAddress">NFT collection address (your ticket inventory)</Label>
              <Input
                id="collectionAddress"
                name="collectionAddress"
                required
                placeholder="Core / Token-Metadata collection you own"
                className="font-mono text-xs"
              />
            </FieldGroup>
            <p className="text-xs text-muted flex gap-1.5 leading-relaxed">
              <Info className="h-3.5 w-3.5 shrink-0 mt-0.5" />
              SolTimy never mints. We verify you control this collection and sell tickets by
              transferring its existing NFTs from the treasury wallet — deposit them there to stock
              inventory (address shown after creation).
            </p>
          </CardBody>
        </Card>

        <Button size="lg" type="submit" loading={submitting}>
          {submitting ? "Verifying collection on-chain…" : "Create event"}
        </Button>
      </form>
    </div>
  );
}
