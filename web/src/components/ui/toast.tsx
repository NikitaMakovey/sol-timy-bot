import {
  createContext,
  useCallback,
  useContext,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { createPortal } from "react-dom";
import { CheckCircle2, XCircle } from "lucide-react";
import { cn } from "@/lib/utils";

interface ToastItem {
  id: number;
  kind: "success" | "error";
  text: string;
}

const ToastContext = createContext<{
  success: (text: string) => void;
  error: (text: string) => void;
} | null>(null);

export function ToastProvider({ children }: { children: ReactNode }) {
  const [items, setItems] = useState<ToastItem[]>([]);
  const nextId = useRef(1);

  const push = useCallback((kind: ToastItem["kind"], text: string) => {
    const id = nextId.current++;
    setItems((xs) => [...xs, { id, kind, text }]);
    setTimeout(() => setItems((xs) => xs.filter((x) => x.id !== id)), 4000);
  }, []);

  return (
    <ToastContext.Provider
      value={{
        success: (t) => push("success", t),
        error: (t) => push("error", t),
      }}
    >
      {children}
      {createPortal(
        <div className="fixed top-3 inset-x-0 z-[60] flex flex-col items-center gap-2 px-4 pointer-events-none">
          {items.map((t) => (
            <div
              key={t.id}
              className={cn(
                "flex items-center gap-2 px-3.5 py-2.5 rounded-field border text-sm shadow-xl animate-fade-up max-w-md",
                t.kind === "success"
                  ? "bg-card border-mint/40 text-ink"
                  : "bg-card border-danger/40 text-ink",
              )}
            >
              {t.kind === "success" ? (
                <CheckCircle2 className="h-4 w-4 text-mint shrink-0" />
              ) : (
                <XCircle className="h-4 w-4 text-danger shrink-0" />
              )}
              {t.text}
            </div>
          ))}
        </div>,
        document.body,
      )}
    </ToastContext.Provider>
  );
}

export function useToast() {
  const ctx = useContext(ToastContext);
  if (!ctx) throw new Error("useToast outside ToastProvider");
  return ctx;
}
