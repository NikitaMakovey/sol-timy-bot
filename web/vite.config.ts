import { fileURLToPath } from "node:url";
import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";

// `global` shim: @solana/web3.js expects a Node-ish global in the browser.
export default defineConfig({
  plugins: [react(), tailwindcss()],
  define: {
    global: "globalThis",
  },
  resolve: {
    alias: {
      "@": fileURLToPath(new URL("./src", import.meta.url)),
    },
  },
  server: {
    port: 5173,
    // Allow access via ngrok tunnels (hostname changes each session on the free tier).
    allowedHosts: [".ngrok-free.app", ".ngrok.io", ".ngrok.app"],
  },
});
