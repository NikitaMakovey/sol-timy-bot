# SolTimy — NFT-ticketed events on Solana (Devnet)
# Convenience targets for running the stack locally, either directly with Node
# or via Docker. Run `make` or `make help` to see everything.

# ---- config (override on the CLI: `make seed HOST=... COUNT=12`) ------------
HOST  ?=
COUNT ?= 8
NAME  ?= SolTimy Demo Tickets

# Compose command (v2 plugin). Override with COMPOSE=... if needed.
COMPOSE ?= docker compose

.DEFAULT_GOAL := help

.PHONY: help
help: ## Show this help
	@grep -E '^[a-zA-Z0-9_-]+:.*?## .*$$' $(MAKEFILE_LIST) \
	  | sort \
	  | awk 'BEGIN{FS=":.*?## "}{printf "  \033[36m%-16s\033[0m %s\n", $$1, $$2}'
	@echo ""
	@echo "Common flows:"
	@echo "  make setup                      # install deps + create the DB + .env files"
	@echo "  make seed HOST=<PHANTOM_PUBKEY> # dev-only: mint a demo collection on Devnet"
	@echo "  make dev                        # run server (:8787) + web (:5173)"
	@echo "  make up                         # same, but in Docker (kept alive)"

# ============================================================================
# Local (Node) workflow — mirrors the README quickstart
# ============================================================================

.PHONY: install
install: ## Install all workspace dependencies
	npm install

server/.env: server/.env.example ## Create server/.env from the example
	cp server/.env.example server/.env

web/.env: web/.env.example ## Create web/.env from the example
	cp web/.env.example web/.env

.PHONY: env
env: server/.env web/.env ## Ensure .env files exist

.PHONY: db
db: ## Create/migrate the SQLite database
	npm run db:setup -w server

.PHONY: setup
setup: install env db ## One-shot: deps + .env files + database
	@echo "\n✅ Setup complete. Next: make seed HOST=<YOUR_PHANTOM_ADDRESS>, then make dev"

.PHONY: seed
seed: ## Dev-only: mint a demo Devnet collection (requires HOST=<pubkey>, ~0.2 devnet SOL)
	@test -n "$(HOST)" || { echo "❌ HOST is required, e.g. make seed HOST=<YOUR_PHANTOM_ADDRESS>"; exit 1; }
	npm run seed:collection -w server -- --host $(HOST) --count $(COUNT) --name "$(NAME)"

.PHONY: dev
dev: ## Run server + web in watch mode
	npm run dev

.PHONY: server
server: ## Run only the API server (:8787)
	npm run dev -w server

.PHONY: web
web: ## Run only the web app (:5173)
	npm run dev -w web

.PHONY: build
build: ## Type-check + build both apps
	npm run build

.PHONY: e2e
e2e: ## Full end-to-end test (needs a running server + seeded collection)
	npm run e2e -w server

.PHONY: smoke
smoke: ## Quick API smoke test (needs a running server)
	cd server && npx tsx scripts/local-smoke.ts

.PHONY: db-reset
db-reset: ## Drop & recreate the SQLite database (destroys local data)
	cd server && npx prisma migrate reset --force

.PHONY: clean
clean: ## Remove build output, DB, uploads and node_modules
	rm -rf node_modules server/node_modules web/node_modules \
	       server/dist web/dist \
	       server/prisma/dev.db server/prisma/dev.db-journal \
	       server/uploads

# ============================================================================
# Docker workflow — keeps the stack alive with restart policies
# ============================================================================

.PHONY: up
up: ## Build & start the stack in Docker (kept alive), detached
	$(COMPOSE) up --build -d
	@echo "\n✅ Web: http://localhost:5173   API: http://localhost:8787/health"

.PHONY: up-fg
up-fg: ## Build & start the stack in the foreground (Ctrl-C to stop)
	$(COMPOSE) up --build

.PHONY: down
down: ## Stop the Docker stack
	$(COMPOSE) down

.PHONY: restart
restart: ## Restart the Docker stack
	$(COMPOSE) restart

.PHONY: logs
logs: ## Tail Docker logs for both services
	$(COMPOSE) logs -f

.PHONY: ps
ps: ## Show Docker stack status
	$(COMPOSE) ps

.PHONY: docker-seed
docker-seed: ## Dev-only: run the demo seeder inside Docker (requires HOST=<pubkey>)
	@test -n "$(HOST)" || { echo "❌ HOST is required, e.g. make docker-seed HOST=<YOUR_PHANTOM_ADDRESS>"; exit 1; }
	$(COMPOSE) run --rm server sh -c "npm run seed:collection -- --host $(HOST) --count $(COUNT) --name \"$(NAME)\""

.PHONY: docker-clean
docker-clean: ## Stop the stack and delete its data volume (destroys DB + uploads)
	$(COMPOSE) down -v
