import { useParams } from "react-router-dom";
import { useQuery } from "@tanstack/react-query";
import { api } from "@/lib/api";
import type { PublicUser } from "@/lib/types";
import { displayNameOf, shortAddress } from "@/lib/utils";
import { Card, CardBody } from "@/components/ui/card";
import { Avatar } from "@/components/ui/avatar";

export function PublicProfilePage() {
  const { wallet = "" } = useParams();
  const { data } = useQuery({
    queryKey: ["user", wallet],
    queryFn: () => api<{ user: PublicUser & { bio?: string | null } }>("GET", `/users/${wallet}`),
  });

  const user = data?.user;
  return (
    <div className="pt-4">
      <Card>
        <CardBody className="flex items-center gap-4 py-6">
          <Avatar size="lg" url={user?.avatarUrl} name={displayNameOf(user ?? { displayName: null, wallet })} />
          <div>
            <div className="text-lg font-semibold">
              {displayNameOf(user ?? { displayName: null, wallet })}
            </div>
            <code className="text-xs text-muted">{shortAddress(wallet, 8)}</code>
            {user?.bio && <p className="text-sm text-muted mt-2">{user.bio}</p>}
          </div>
        </CardBody>
      </Card>
    </div>
  );
}
