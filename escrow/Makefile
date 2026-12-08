# Build & test the timy_escrow program. Run from escrow/ (mise picks up the
# repo-level rust toolchain).
PROGRAM_ID      := 8M89GNxqsGKevFWS1CfwsGgcq3iQnon28yKzajYRz8UV
PROGRAM_KEYPAIR := keys/timy_escrow-keypair.json
DEPLOY_DIR      := target/deploy

.PHONY: build test unit check-id

# cargo build-sbf generates a random program keypair in target/deploy when none
# exists; install the real one first so `solana program deploy` uses the id
# declared in declare_id!.
build:
	mkdir -p $(DEPLOY_DIR)
	cp $(PROGRAM_KEYPAIR) $(DEPLOY_DIR)/timy_escrow-keypair.json
	cargo build-sbf --manifest-path programs/timy-escrow/Cargo.toml
	$(MAKE) check-id

check-id:
	@test "`solana-keygen pubkey $(DEPLOY_DIR)/timy_escrow-keypair.json`" = "$(PROGRAM_ID)" \
		|| (echo "program keypair does not match declare_id!" && exit 1)
	@echo "program id OK: $(PROGRAM_ID)"

# Host unit tests (parsers, encoders) + litesvm integration tests against the
# built .so and the mainnet mpl_core.so fixture.
test: build
	cargo test --workspace

unit:
	cargo test -p timy-escrow -p timy-escrow-client
