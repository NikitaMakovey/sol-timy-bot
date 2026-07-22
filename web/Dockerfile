# SolTimy web app — React 18 + Vite SPA.
# Runs the Vite dev server so it stays hot-reloadable and avoids a build-time
# typecheck gate. VITE_* config falls back to localhost defaults (the browser
# talks to the API via the published :8787 port on the host), and can be
# overridden via env at compose runtime.
FROM node:22-bookworm-slim

WORKDIR /app/web

COPY web/package.json ./
# --legacy-peer-deps: @phantom/react-sdk declares a React 19 peer while the app
# pins React 18 (works fine at runtime); matches the repo's existing install.
RUN npm install --legacy-peer-deps

COPY web/ ./

EXPOSE 5173

# --host binds 0.0.0.0 so the container port is reachable from the host.
CMD ["npx", "vite", "--host", "0.0.0.0", "--port", "5173"]
