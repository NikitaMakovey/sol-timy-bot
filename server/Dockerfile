# SolTimy API server — Fastify + Prisma (SQLite) on Solana Devnet.
# Build context is the repo root (see docker-compose.yml) so this Dockerfile
# references paths as server/... . The server workspace declares all its own
# deps, so we install it standalone (no root workspace juggling needed).
FROM node:22-bookworm-slim

# Prisma's query engine needs OpenSSL; ca-certificates for HTTPS RPC calls.
RUN apt-get update \
  && apt-get install -y --no-install-recommends openssl ca-certificates \
  && rm -rf /var/lib/apt/lists/*

WORKDIR /app/server

# Install deps first for better layer caching.
COPY server/package.json ./
RUN npm install --legacy-peer-deps

# App source + Prisma schema/migrations.
COPY server/ ./

# Generate the Prisma client against the copied schema.
RUN npx prisma generate

EXPOSE 8787

# Apply migrations (idempotent) on every boot, then start the API.
CMD ["sh", "-c", "npx prisma migrate deploy && npm run dev"]
