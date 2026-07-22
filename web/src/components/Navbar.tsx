import { useState } from "react";
import { Link, useNavigate } from "react-router-dom";
import { useModal } from "@phantom/react-sdk";
import { Plus, Ticket, CalendarRange, User as UserIcon, LogOut, Zap } from "lucide-react";
import { useAuth } from "@/lib/auth";
import { displayNameOf, shortAddress } from "@/lib/utils";
import { Button } from "@/components/ui/button";
import { Avatar } from "@/components/ui/avatar";

export function Navbar() {
  const { wallet, user, isSigningIn, signOut } = useAuth();
  const { open } = useModal();
  const [menuOpen, setMenuOpen] = useState(false);
  const navigate = useNavigate();

  return (
    <header className="sticky top-0 z-40 bg-bg/80 backdrop-blur-lg border-b border-border">
      <div className="max-w-xl mx-auto flex items-center justify-between px-4 h-14">
        <Link to="/" className="flex items-center gap-1.5 font-bold text-lg tracking-tight">
          <Zap className="h-5 w-5 text-mint" fill="currentColor" />
          SolTimy
        </Link>

        {wallet ? (
          <div className="flex items-center gap-2">
            <Button size="sm" variant="secondary" onClick={() => navigate("/create")}>
              <Plus className="h-3.5 w-3.5" /> Event
            </Button>
            <div className="relative">
              <button
                onClick={() => setMenuOpen((v) => !v)}
                className="rounded-full ring-2 ring-transparent hover:ring-accent/50 transition-all"
                aria-label="Account menu"
              >
                <Avatar url={user?.avatarUrl} name={displayNameOf(user ?? { displayName: null, wallet })} />
              </button>
              {menuOpen && (
                <>
                  <div className="fixed inset-0 z-40" onClick={() => setMenuOpen(false)} />
                  <div className="absolute right-0 mt-2 z-50 w-52 bg-card border border-border rounded-card shadow-2xl overflow-hidden animate-fade-up">
                    <div className="px-3.5 py-3 border-b border-border">
                      <div className="text-sm font-semibold truncate">
                        {displayNameOf(user ?? { displayName: null, wallet })}
                      </div>
                      <div className="text-xs text-muted font-mono">{shortAddress(wallet)}</div>
                    </div>
                    {[
                      { to: "/tickets", icon: Ticket, label: "My tickets" },
                      { to: "/hosting", icon: CalendarRange, label: "My events" },
                      { to: "/profile", icon: UserIcon, label: "Profile" },
                    ].map(({ to, icon: Icon, label }) => (
                      <Link
                        key={to}
                        to={to}
                        onClick={() => setMenuOpen(false)}
                        className="flex items-center gap-2.5 px-3.5 py-2.5 text-sm text-ink hover:bg-elevated"
                      >
                        <Icon className="h-4 w-4 text-muted" /> {label}
                      </Link>
                    ))}
                    <button
                      onClick={() => {
                        setMenuOpen(false);
                        void signOut();
                      }}
                      className="flex w-full items-center gap-2.5 px-3.5 py-2.5 text-sm text-danger hover:bg-elevated"
                    >
                      <LogOut className="h-4 w-4" /> Sign out
                    </button>
                  </div>
                </>
              )}
            </div>
          </div>
        ) : (
          <Button size="sm" onClick={open} loading={isSigningIn}>
            Connect Wallet
          </Button>
        )}
      </div>
    </header>
  );
}
