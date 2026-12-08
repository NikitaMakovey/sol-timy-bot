# timy_escrow

On-chain escrow for SolTimy tickets. A host deposits mpl-core ticket assets into a
`Sale` PDA; `buy` pays the host **and** transfers the asset to the buyer in **one
instruction**, so a buyer can never pay for a ticket that was already sold (no refunds,
no platform hot key holding inventory). The binding spec is
[`docs/ARCHITECTURE-rust.md` §1](../docs/ARCHITECTURE-rust.md#1-escrow-program-timy_escrow).

| crate | path | what |
|---|---|---|
| `timy-escrow` | `programs/timy-escrow` | Anchor program (`anchor-lang =1.2.2`), id `8M89GNxqsGKevFWS1CfwsGgcq3iQnon28yKzajYRz8UV` |
| `timy-escrow-client` | `client` | no-Anchor helpers: PDAs, ix builders, `Sale`/`Receipt` decoding, event log parser, error codes |
| `timy-escrow-tests` | `tests` | litesvm harness + integration tests (real `mpl_core.so`) |

## What the program does

| ix | signer | effect |
|---|---|---|
| `create_sale(event_id, price_lamports, max_per_wallet)` | host | `Sale` PDA `[b"sale", host, event_id]`; the collection must be mpl-core, updated by the host, without forbidden plugins |
| `update_sale(price?, max_per_wallet?, paused?)` | host | a free sale always needs `max_per_wallet >= 1` |
| `deposit` | host | CPI `TransferV1` host → Sale PDA (asset must be owned by the host, in the sale's collection, no forbidden plugins); emits `TicketDeposited` |
| `buy(order_ref, max_price_lamports)` | buyer | System transfer buyer → payout, CPI `TransferV1` Sale PDA → buyer (`invoke_signed`), `Receipt` per (sale, buyer) for the wallet limit; emits `TicketPurchased` |
| `withdraw` | host | CPI `TransferV1` Sale PDA → host; emits `TicketWithdrawn` |

Design points:

- The **Sale PDA is the Core owner** of deposited tickets; nobody holds a private key for the inventory.
- mpl-core is called through a **hand-encoded `TransferV1` CPI** (`[14, 0]` + 7 accounts, optional
  ones replaced by the mpl-core program id), so the program does not depend on the `mpl-core` crate.
  The Core account parser (`core_asset.rs`) reads `AssetV1`/`CollectionV1` and the plugin registry.
- **Forbidden plugins** (`PermanentTransfer/Burn/FreezeDelegate`, lifecycle-vetoing external
  adapters) are rejected: they would let someone move, burn or freeze a ticket after it was sold.
- `max_price_lamports` protects the buyer from a price change between quote and signature.

Errors (Anchor custom codes, append-only): `Paused 6000, WrongCollection 6001, AssetNotInSale 6002,
NotHost 6003, WalletLimitReached 6004, InvalidCollection 6005, InvalidAsset 6006, MathOverflow 6007,
PriceChanged 6008, FreeSaleNeedsLimit 6009, ForbiddenPlugin 6010, AssetNotOwnedByHost 6011`.
A `payout` other than `sale.payout` in `buy` fails with Anchor `ConstraintHasOne` (2001).

## Build

Toolchain: Rust 1.100.1 (repo `mise.toml`), cargo-build-sbf 4.1.0 / platform-tools v1.54.
The Anchor CLI is **not** needed.

```sh
cd escrow
make build   # installs keys/timy_escrow-keypair.json into target/deploy, cargo build-sbf, checks the id
# or from the repo root:
make escrow-build
```

Equivalent raw commands:

```sh
cp keys/timy_escrow-keypair.json target/deploy/timy_escrow-keypair.json
cargo build-sbf --manifest-path programs/timy-escrow/Cargo.toml   # -> target/deploy/timy_escrow.so
```

`keys/` is gitignored; without the keypair `make build` fails the id check on purpose
(a random keypair would deploy to a different address than `declare_id!`).

## Run locally

```sh
solana-test-validator --reset \
  --bpf-program 8M89GNxqsGKevFWS1CfwsGgcq3iQnon28yKzajYRz8UV target/deploy/timy_escrow.so \
  --bpf-program CoREENxT6tW1HoK8ypY1SxRMZTcVPm7R94rH4PZNhX7d tests/fixtures/mpl_core.so
```

Devnet deploy (not done yet; mpl-core is already deployed on devnet at the same id):

```sh
solana config set --url devnet
solana program deploy target/deploy/timy_escrow.so --program-id target/deploy/timy_escrow-keypair.json
```

## Test

```sh
make test    # build + cargo test --workspace
make unit    # host-only unit tests (parsers, encoders), no .so needed
# from the repo root:
make escrow-test
```

What is covered (`tests/tests/`):

- `escrow.rs` — litesvm with the real mainnet `mpl_core.so`: every instruction's happy path,
  **every error code**, atomicity (a failed CPI moves no lamports), wallet limit, several buyers
  racing for one asset, a second sale on the same collection trying to take the first sale's
  assets, forbidden plugins at collection and asset level, price protection.
- `layout.rs` — `timy-escrow-client` against the Anchor program: discriminators, account order,
  signer/writable flags, `Sale`/`Receipt` byte layout, error codes.

`TIMY_ESCROW_SO=/path/to/timy_escrow.so` overrides the program binary the tests load.
The program is also exercised on a real `solana-test-validator` by `e2e/` (`make e2e`,
`make loadtest`).

## Using the client from other crates

```toml
timy-escrow-client = { path = "../escrow/client" }
```

Its public types are `solana-pubkey 4.x` `Pubkey` (= `solana-address 2.x`) and
`solana-instruction 3.5+` `Instruction`/`AccountMeta` (verified to be the same
types litesvm 0.18.3 uses). If a consumer pulls a different major of
`solana-pubkey`/`solana-address`, convert via `Pubkey::new_from_array(k.to_bytes())`.

## Operational notes

- `payout` must be able to receive `price_lamports`: a brand-new (0-lamport)
  payout wallet needs `price_lamports >= rent-exempt minimum` (~0.00089 SOL),
  otherwise the first paid `buy` fails (atomically).
- The buyer additionally pays the `Receipt` rent (~0.00147 SOL, 83 bytes) on the first purchase per sale.
- `create_sale` with a collection whose update authority is not the host fails with `NotHost`;
  a non-mpl-core / malformed collection with `InvalidCollection`.
