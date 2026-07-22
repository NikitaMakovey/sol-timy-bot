import { Buffer } from "buffer";
import React from "react";
import ReactDOM from "react-dom/client";
import { BrowserRouter } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { PhantomProvider, darkTheme } from "@phantom/react-sdk";
import { AddressType } from "@phantom/browser-sdk";
import { App } from "./App";
import { AuthProvider } from "./lib/auth";
import { ToastProvider } from "./components/ui/toast";
import { PHANTOM_APP_ID } from "./lib/config";
import "./index.css";

// @solana/web3.js expects Node's Buffer in the browser.
globalThis.Buffer = Buffer;

const queryClient = new QueryClient({
  defaultOptions: { queries: { retry: 1, staleTime: 10_000 } },
});

/**
 * Wallet config (spec §4/§9): injected Phantom always works; Google/Apple
 * embedded wallets switch on automatically once VITE_PHANTOM_APP_ID is set
 * (needed later for the Telegram Mini App, where extensions don't exist).
 */
type PhantomConfig = Parameters<typeof PhantomProvider>[0]["config"];
const phantomConfig: PhantomConfig = {
  providers: PHANTOM_APP_ID ? ["google", "apple", "phantom", "injected"] : ["injected"],
  ...(PHANTOM_APP_ID ? { appId: PHANTOM_APP_ID } : {}),
  addressTypes: [AddressType.solana],
};

ReactDOM.createRoot(document.getElementById("root")!).render(
  <React.StrictMode>
    <PhantomProvider config={phantomConfig} theme={darkTheme} appName="SolTimy">
      <QueryClientProvider client={queryClient}>
        <BrowserRouter>
          <ToastProvider>
            <AuthProvider>
              <App />
            </AuthProvider>
          </ToastProvider>
        </BrowserRouter>
      </QueryClientProvider>
    </PhantomProvider>
  </React.StrictMode>,
);
