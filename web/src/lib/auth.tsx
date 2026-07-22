import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { useDisconnect } from "@phantom/react-sdk";
import { api, session } from "./api";
import { useWallet } from "./wallet";
import type { User } from "./types";

interface AuthState {
  /** wallet address bound to the app session (JWT), not just the connected wallet */
  wallet: string | null;
  user: User | null;
  isSigningIn: boolean;
  isNewUser: boolean;
  refreshUser: () => Promise<void>;
  signOut: () => Promise<void>;
}

const AuthContext = createContext<AuthState | null>(null);

function walletFromToken(token: string | null): string | null {
  if (!token) return null;
  try {
    return (JSON.parse(atob(token.split(".")[1])) as { wallet?: string }).wallet ?? null;
  } catch {
    return null;
  }
}

/**
 * SIWS session manager (spec §6.1). When a wallet connects and there is no
 * matching app session, it automatically requests one signMessage and trades
 * it for a JWT. getgems-style: connect IS login.
 */
export function AuthProvider({ children }: { children: ReactNode }) {
  const { address, isConnected, signMessage, ensureDevnet } = useWallet();
  const { disconnect } = useDisconnect();
  const [wallet, setWallet] = useState<string | null>(walletFromToken(session.token));
  const [user, setUser] = useState<User | null>(null);
  const [isSigningIn, setIsSigningIn] = useState(false);
  const [isNewUser, setIsNewUser] = useState(false);
  const signingRef = useRef(false);

  const refreshUser = useCallback(async () => {
    if (!session.token) {
      setUser(null);
      return;
    }
    try {
      const { user } = await api<{ user: User }>("GET", "/me");
      setUser(user);
    } catch {
      setUser(null);
      setWallet(walletFromToken(session.token));
    }
  }, []);

  const signOut = useCallback(async () => {
    session.clear();
    setWallet(null);
    setUser(null);
    setIsNewUser(false);
    try {
      await disconnect();
    } catch {
      /* already disconnected */
    }
  }, [disconnect]);

  // Auto-SIWS: connected wallet without (or with a mismatched) session → sign in.
  useEffect(() => {
    if (!isConnected || !address) return;
    if (wallet === address && session.token) return;
    if (signingRef.current) return;
    signingRef.current = true;
    setIsSigningIn(true);
    (async () => {
      try {
        await ensureDevnet();
        const nonce = await api<{ nonce: string; issuedAt: string; message: string }>(
          "POST",
          "/auth/nonce",
          { wallet: address },
        );
        const signature = await signMessage(nonce.message);
        const res = await api<{ token: string; user: User; isNewUser: boolean }>(
          "POST",
          "/auth/verify",
          { wallet: address, nonce: nonce.nonce, issuedAt: nonce.issuedAt, signature },
        );
        session.set(res.token);
        setWallet(address);
        setUser(res.user);
        setIsNewUser(res.isNewUser);
      } catch (e) {
        console.error("SIWS failed", e);
      } finally {
        signingRef.current = false;
        setIsSigningIn(false);
      }
    })();
  }, [isConnected, address, wallet, signMessage, ensureDevnet]);

  useEffect(() => {
    void refreshUser();
  }, [refreshUser, wallet]);

  return (
    <AuthContext.Provider value={{ wallet, user, isSigningIn, isNewUser, refreshUser, signOut }}>
      {children}
    </AuthContext.Provider>
  );
}

export function useAuth(): AuthState {
  const ctx = useContext(AuthContext);
  if (!ctx) throw new Error("useAuth outside AuthProvider");
  return ctx;
}
