# SolTimy — NFT-ticketed events on Solana (Devnet)
# Convenience targets for running the stack locally, either directly with Node
# or via Docker. Run `make` or `make help` to see everything.

# ---- config (override on the CLI: `make seed HOST=... COUNT=12`) ------------
HOST  ?=
PAYER ?=
COUNT ?= 8
NAME  ?= SolTimy Demo Tickets

# Compose command (v2 plugin). Override with COMPOSE=... if needed.
COMPOSE ?= docker compose

# ---- Rust stack (escrow / indexer / e2e) ------------------------------------
# Test Postgres used by indexer DB tests and e2e (container `timy-pg-test`).
PG_TEST_CONTAINER ?= timy-pg-test
PG_TEST_PORT      ?= 55432
PG_TEST_IMAGE     ?= postgres:17
TEST_DATABASE_URL ?= postgres://postgres:postgres@127.0.0.1:$(PG_TEST_PORT)/postgres
# Admin URL the e2e harness / loadgen use to create their throwaway databases.
E2E_PG_ADMIN_URL  ?= $(TEST_DATABASE_URL)
# Load test: extra loadgen flags and report path. The default does NOT overwrite the
# checked-in docs/loadtest-results.md; pass LOADTEST_OUT=docs/loadtest-results.md to do so.
LOADGEN_ARGS ?=
LOADTEST_OUT ?= e2e/target/loadtest-results.md

.DEFAULT_GOAL := help

.PHONY: help
help: ## Show this help
	@grep -E '^[a-zA-Z0-9_-]+:.*?## .*$$' $(MAKEFILE_LIST) \
	  | sort \
	  | awk 'BEGIN{FS=":.*?## "}{printf "  \033[36m%-16s\033[0m %s\n", $$1, $$2}'
	@echo ""
	@echo "Common flows:"
	@echo "  make setup                      # install deps + create the DB + .env files"
	@echo "  make seed HOST=<PHANTOM_PUBKEY> # dev-only: mint a demo Core collection to HOST on Devnet"
	@echo "  make dev                        # run server (:8787) + web (:5173)"
	@echo "  make up                         # same, but in Docker (kept alive)"
	@echo "  make up-indexer                 # Docker stack + Postgres + Rust chain indexer"
	@echo "  make escrow-test indexer-test   # Rust unit/integration suites"
	@echo "  make e2e / make loadtest        # Rust e2e (test-validator) / escrow buy race"

# ============================================================================
# Local (Node) workflow — mirrors the README quickstart
# ============================================================================

.PHONY: install
install: ## Install all workspace dependencies from yarn.lock
	yarn install --frozen-lockfile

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
seed: ## Dev-only: mint a demo Core collection + assets to HOST on Devnet (HOST=<pubkey> [PAYER=<keypair.json>])
	@test -n "$(HOST)" || { echo "❌ HOST is required, e.g. make seed HOST=<YOUR_PHANTOM_ADDRESS>"; exit 1; }
	npm run seed:collection -w server -- --host $(HOST) --count $(COUNT) --name "$(NAME)" $(if $(PAYER),--payer $(PAYER),)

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

.PHONY: server-test
server-test: ## Hermetic server integration test (webhook, escrow orders, encodings)
	npm run test:chain-events -w server

.PHONY: web-test
web-test: ## Web unit tests (escrow builders/decoders, utils)
	npm test -w web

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

.PHONY: docker-clean
docker-clean: ## Stop the stack and delete its data volume (destroys DB + uploads)
	$(COMPOSE) down -v

.PHONY: up-indexer
up-indexer: ## Docker: stack + Postgres + Rust indexer (profile `indexer`), detached
	INDEXER_URL=http://indexer:8790 $(COMPOSE) --profile indexer up --build -d
	@echo "\n✅ Web: http://localhost:5173   API: http://localhost:8787/health   Indexer: http://localhost:8790/health"

.PHONY: down-indexer
down-indexer: ## Docker: stop the stack including the indexer profile
	$(COMPOSE) --profile indexer down

# ============================================================================
# Rust stack — escrow program, chain indexer, e2e + load tests
# (docs/ARCHITECTURE-rust.md). cargo comes from the repo's mise.toml toolchain.
# ============================================================================

.PHONY: escrow-build
escrow-build: ## Build the timy_escrow program (.so) and check its program id
	$(MAKE) -C escrow build

.PHONY: escrow-test
escrow-test: ## Build + run escrow unit and litesvm integration tests
	$(MAKE) -C escrow test

.PHONY: pg-test
pg-test: ## Start (or create) the test Postgres container `timy-pg-test`
	@if docker inspect $(PG_TEST_CONTAINER) >/dev/null 2>&1; then \
	  docker start $(PG_TEST_CONTAINER) >/dev/null || exit 1; \
	else \
	  docker run -d --name $(PG_TEST_CONTAINER) -e POSTGRES_PASSWORD=postgres \
	    -p $(PG_TEST_PORT):5432 $(PG_TEST_IMAGE) >/dev/null || exit 1; \
	fi
	@for i in $$(seq 1 30); do \
	  docker exec $(PG_TEST_CONTAINER) pg_isready -U postgres -h 127.0.0.1 >/dev/null 2>&1 \
	    && { echo "Postgres ready: $(TEST_DATABASE_URL)"; exit 0; }; \
	  sleep 1; \
	done; echo "Postgres in $(PG_TEST_CONTAINER) did not become ready"; exit 1

.PHONY: indexer-test
indexer-test: pg-test ## Indexer tests incl. the Postgres-backed ones (starts pg-test)
	cd indexer && TEST_DATABASE_URL=$(TEST_DATABASE_URL) cargo test -- --include-ignored

.PHONY: indexer-build
indexer-build: ## Build the indexer release binary (used by e2e / loadtest)
	cd indexer && cargo build --release

.PHONY: indexer
indexer: ## Run the indexer locally (needs indexer/.env, see indexer/.env.example)
	@test -f indexer/.env || { echo "❌ indexer/.env missing: cp indexer/.env.example indexer/.env"; exit 1; }
	cd indexer && cargo run --release

.PHONY: e2e
e2e: escrow-build indexer-build pg-test ## Rust e2e: test-validator + Postgres + indexer + webhook sink (~2.5 min)
	cd e2e && E2E_PG_ADMIN_URL=$(E2E_PG_ADMIN_URL) cargo test -- --include-ignored

.PHONY: loadtest
loadtest: escrow-build indexer-build pg-test ## Escrow buy race via loadgen (LOADGEN_ARGS=..., LOADTEST_OUT=...)
	cd e2e && E2E_PG_ADMIN_URL=$(E2E_PG_ADMIN_URL) cargo run --release --bin loadgen -- --out $(abspath $(LOADTEST_OUT)) $(LOADGEN_ARGS)

.PHONY: rust-test
rust-test: escrow-test indexer-test e2e ## All Rust suites: escrow, indexer (+DB), e2e
