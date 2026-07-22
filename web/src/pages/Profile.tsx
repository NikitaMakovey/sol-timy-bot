import { useEffect, useState, type FormEvent } from "react";
import { useSearchParams } from "react-router-dom";
import { Camera } from "lucide-react";
import { api, ApiError, uploadImage } from "@/lib/api";
import { useAuth } from "@/lib/auth";
import type { User } from "@/lib/types";
import { displayNameOf, shortAddress } from "@/lib/utils";
import { Button } from "@/components/ui/button";
import { Card, CardBody } from "@/components/ui/card";
import { FieldGroup, Input, Label, Textarea } from "@/components/ui/field";
import { Avatar } from "@/components/ui/avatar";
import { useToast } from "@/components/ui/toast";

export function ProfilePage() {
  const { wallet, user, refreshUser } = useAuth();
  const [params] = useSearchParams();
  const toast = useToast();
  const [avatarUrl, setAvatarUrl] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const isWelcome = params.get("welcome") === "1";

  useEffect(() => {
    setAvatarUrl(user?.avatarUrl ?? null);
  }, [user?.avatarUrl]);

  if (!wallet) {
    return <div className="text-center py-20 text-sm text-muted">Connect your wallet first.</div>;
  }

  const onAvatar = async (file: File | undefined) => {
    if (!file) return;
    try {
      setAvatarUrl(await uploadImage(file));
    } catch (e) {
      toast.error(e instanceof ApiError ? e.message : "Upload failed");
    }
  };

  const onSubmit = async (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    const f = new FormData(e.currentTarget);
    const displayName = String(f.get("displayName") ?? "").trim();
    if (!displayName) {
      toast.error("Display name is required");
      return;
    }
    setSaving(true);
    try {
      await api<{ user: User }>("PATCH", "/me", {
        displayName,
        avatarUrl,
        bio: f.get("bio"),
        contact: f.get("contact"),
      });
      await refreshUser();
      toast.success("Profile saved");
    } catch (err) {
      toast.error(err instanceof ApiError ? err.message : "Could not save profile");
    } finally {
      setSaving(false);
    }
  };

  return (
    <div className="pb-10">
      <h1 className="text-2xl font-bold tracking-tight pt-2 mb-1">
        {isWelcome ? "Welcome to SolTimy 👋" : "Profile"}
      </h1>
      {isWelcome && (
        <p className="text-sm text-muted mb-4">Set up how other attendees and hosts will see you.</p>
      )}

      <Card className="mt-3">
        <CardBody>
          <form onSubmit={onSubmit} className="space-y-4">
            <div className="flex items-center gap-4">
              <label className="relative cursor-pointer group">
                <Avatar
                  size="lg"
                  url={avatarUrl}
                  name={displayNameOf(user ?? { displayName: null, wallet })}
                />
                <span className="absolute inset-0 rounded-full bg-black/50 opacity-0 group-hover:opacity-100 transition-opacity flex items-center justify-center">
                  <Camera className="h-5 w-5 text-white" />
                </span>
                <input
                  type="file"
                  accept="image/png,image/jpeg,image/webp"
                  className="hidden"
                  onChange={(e) => void onAvatar(e.target.files?.[0])}
                />
              </label>
              <div>
                <div className="text-sm font-medium">Solana wallet</div>
                <code className="text-xs text-muted">{shortAddress(wallet, 8)}</code>
              </div>
            </div>

            <FieldGroup>
              <Label htmlFor="displayName">Display name</Label>
              <Input
                id="displayName"
                name="displayName"
                required
                defaultValue={user?.displayName ?? ""}
                placeholder="Ana from Lisbon"
                maxLength={64}
              />
            </FieldGroup>

            <FieldGroup>
              <Label htmlFor="bio">Bio (optional)</Label>
              <Textarea id="bio" name="bio" defaultValue={user?.bio ?? ""} placeholder="A line about you" />
            </FieldGroup>

            <FieldGroup>
              <Label htmlFor="contact">Contact (optional, shown to hosts)</Label>
              <Input
                id="contact"
                name="contact"
                defaultValue={user?.contact ?? ""}
                placeholder="@telegram / email"
              />
            </FieldGroup>

            <Button size="lg" type="submit" loading={saving}>
              Save profile
            </Button>
          </form>
        </CardBody>
      </Card>
    </div>
  );
}
