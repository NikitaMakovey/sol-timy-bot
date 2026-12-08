//! litesvm harness for `timy_escrow`.
//!
//! Loads the SBF build `escrow/target/deploy/timy_escrow.so` (run
//! `make build` / `cargo build-sbf` first) and the mainnet mpl-core binary
//! `escrow/tests/fixtures/mpl_core.so`, and creates real Core collections and
//! assets through hand-encoded mpl-core instructions (layouts from mpl-core
//! 0.12.1 `generated/instructions/*`).

// `TxResult` mirrors litesvm's own `TransactionResult`, whose error is large.
#![allow(clippy::result_large_err)]

use std::path::PathBuf;

use litesvm::types::{FailedTransactionMetadata, TransactionMetadata};
use litesvm::LiteSVM;
use solana_instruction_error::InstructionError;
use solana_keypair::Keypair;
use solana_signer::Signer;
use solana_transaction::Transaction;
use solana_transaction_error::TransactionError;
pub use timy_escrow_client::{self as client, AccountMeta, Instruction, Pubkey};
use timy_escrow_client::{MPL_CORE_ID, PROGRAM_ID, SYSTEM_PROGRAM_ID};

pub const LAMPORTS_PER_SOL: u64 = 1_000_000_000;

pub type TxResult = Result<TransactionMetadata, FailedTransactionMetadata>;

fn escrow_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..")
}

pub fn program_so_path() -> PathBuf {
    std::env::var_os("TIMY_ESCROW_SO")
        .map(PathBuf::from)
        .unwrap_or_else(|| escrow_dir().join("target/deploy/timy_escrow.so"))
}

pub fn mpl_core_so_path() -> PathBuf {
    escrow_dir().join("tests/fixtures/mpl_core.so")
}

/// A litesvm instance with both programs loaded.
pub struct Env {
    pub svm: LiteSVM,
}

impl Default for Env {
    fn default() -> Self {
        Self::new()
    }
}

impl Env {
    pub fn new() -> Self {
        let mut svm = LiteSVM::new();
        let so = program_so_path();
        assert!(
            so.exists(),
            "{} missing — build it first: cd escrow && make build",
            so.display()
        );
        svm.add_program_from_file(PROGRAM_ID, &so)
            .expect("load timy_escrow.so");
        svm.add_program_from_file(MPL_CORE_ID, mpl_core_so_path())
            .expect("load mpl_core.so");
        Self { svm }
    }

    /// A funded fresh keypair.
    pub fn funded(&mut self, lamports: u64) -> Keypair {
        let kp = Keypair::new();
        self.svm.airdrop(&kp.pubkey(), lamports).expect("airdrop");
        kp
    }

    pub fn balance(&self, key: &Pubkey) -> u64 {
        self.svm.get_balance(key).unwrap_or(0)
    }

    /// Send `ixs` with `signers[0]` as fee payer. The blockhash is expired
    /// afterwards so that a byte-identical retry is a *new* transaction rather
    /// than an `AlreadyProcessed` duplicate.
    pub fn send(&mut self, ixs: &[Instruction], signers: &[&Keypair]) -> TxResult {
        let tx = Transaction::new_signed_with_payer(
            ixs,
            Some(&signers[0].pubkey()),
            signers,
            self.svm.latest_blockhash(),
        );
        let res = self.svm.send_transaction(tx);
        self.svm.expire_blockhash();
        res
    }

    pub fn account_data(&self, key: &Pubkey) -> Vec<u8> {
        self.svm
            .get_account(key)
            .unwrap_or_else(|| panic!("account {key} missing"))
            .data
    }

    pub fn sale(&self, sale: &Pubkey) -> client::SaleAccount {
        client::SaleAccount::try_from_bytes(&self.account_data(sale)).expect("decode Sale")
    }

    pub fn receipt(&self, receipt: &Pubkey) -> Option<client::ReceiptAccount> {
        self.svm
            .get_account(receipt)
            .filter(|a| !a.data.is_empty())
            .map(|a| client::ReceiptAccount::try_from_bytes(&a.data).expect("decode Receipt"))
    }

    /// Current mpl-core owner of `asset` (base AssetV1 bytes 1..33).
    pub fn core_owner(&self, asset: &Pubkey) -> Pubkey {
        let acc = self.svm.get_account(asset).expect("asset exists");
        assert_eq!(acc.owner, MPL_CORE_ID);
        assert_eq!(acc.data[0], 1, "AssetV1 key byte");
        Pubkey::new_from_array(acc.data[1..33].try_into().unwrap())
    }

    // ------------------------------------------------------------ mpl-core

    /// Create a plain Core collection whose update authority is `authority`.
    pub fn create_collection(&mut self, authority: &Keypair) -> Pubkey {
        self.create_collection_with(authority, &[], &[])
            .expect("CreateCollectionV2")
    }

    /// Create a Core collection (`CreateCollectionV2`) with collection-level
    /// `plugins` and external plugin `adapters`.
    pub fn create_collection_with(
        &mut self,
        authority: &Keypair,
        plugins: &[mpl_core::Plugin],
        adapters: &[mpl_core::Adapter],
    ) -> Result<Pubkey, FailedTransactionMetadata> {
        let collection = Keypair::new();
        let mut data = vec![mpl_core::CREATE_COLLECTION_V2];
        mpl_core::borsh_string(&mut data, "World Cup Party");
        mpl_core::borsh_string(&mut data, "https://example.com/collection.json");
        mpl_core::encode_plugins(&mut data, plugins);
        mpl_core::encode_adapters(&mut data, adapters);
        let ix = Instruction {
            program_id: MPL_CORE_ID,
            accounts: vec![
                AccountMeta::new(collection.pubkey(), true),
                AccountMeta::new_readonly(authority.pubkey(), false),
                AccountMeta::new(authority.pubkey(), true),
                AccountMeta::new_readonly(SYSTEM_PROGRAM_ID, false),
            ],
            data,
        };
        self.send(&[ix], &[authority, &collection])?;
        Ok(collection.pubkey())
    }

    /// Mint a plain Core asset into `collection` (signed by its update
    /// authority), owned by `owner`.
    pub fn create_asset(&mut self, authority: &Keypair, collection: &Pubkey, owner: &Pubkey, name: &str) -> Pubkey {
        self.create_asset_with(authority, collection, owner, name, &[])
    }

    /// Mint a Core asset (`CreateV1`) with asset-level `plugins`.
    pub fn create_asset_with(
        &mut self,
        authority: &Keypair,
        collection: &Pubkey,
        owner: &Pubkey,
        name: &str,
        plugins: &[mpl_core::Plugin],
    ) -> Pubkey {
        let asset = Keypair::new();
        let mut data = vec![mpl_core::CREATE_V1, 0 /* DataState::AccountState */];
        mpl_core::borsh_string(&mut data, name);
        mpl_core::borsh_string(&mut data, "https://example.com/asset.json");
        mpl_core::encode_plugins(&mut data, plugins);
        let ix = Instruction {
            program_id: MPL_CORE_ID,
            accounts: vec![
                AccountMeta::new(asset.pubkey(), true),
                AccountMeta::new(*collection, false),
                AccountMeta::new_readonly(authority.pubkey(), true),
                AccountMeta::new(authority.pubkey(), true),
                AccountMeta::new_readonly(*owner, false),
                AccountMeta::new_readonly(MPL_CORE_ID, false), // update_authority: None (collection)
                AccountMeta::new_readonly(SYSTEM_PROGRAM_ID, false),
                AccountMeta::new_readonly(MPL_CORE_ID, false), // log_wrapper: None
            ],
            data,
        };
        self.send(&[ix], &[authority, &asset]).expect("CreateV1");
        asset.pubkey()
    }

    /// Transfer `asset` from `authority` (owner or transfer delegate) to `new_owner`.
    pub fn core_transfer(&mut self, authority: &Keypair, asset: &Pubkey, collection: &Pubkey, new_owner: &Pubkey) -> TxResult {
        let ix = Instruction {
            program_id: MPL_CORE_ID,
            accounts: vec![
                AccountMeta::new(*asset, false),
                AccountMeta::new_readonly(*collection, false),
                AccountMeta::new(authority.pubkey(), true),
                AccountMeta::new_readonly(authority.pubkey(), true),
                AccountMeta::new_readonly(*new_owner, false),
                AccountMeta::new_readonly(SYSTEM_PROGRAM_ID, false),
                AccountMeta::new_readonly(MPL_CORE_ID, false),
            ],
            data: vec![mpl_core::TRANSFER_V1, 0],
        };
        self.send(&[ix], &[authority])
    }

    /// Set the collection's `PermanentFreezeDelegate.frozen`.
    pub fn set_collection_frozen(&mut self, authority: &Keypair, collection: &Pubkey, frozen: bool) -> TxResult {
        let ix = Instruction {
            program_id: MPL_CORE_ID,
            accounts: vec![
                AccountMeta::new(*collection, false),
                AccountMeta::new(authority.pubkey(), true),
                AccountMeta::new_readonly(authority.pubkey(), true),
                AccountMeta::new_readonly(SYSTEM_PROGRAM_ID, false),
                AccountMeta::new_readonly(MPL_CORE_ID, false),
            ],
            data: vec![
                mpl_core::UPDATE_COLLECTION_PLUGIN_V1,
                mpl_core::PLUGIN_PERMANENT_FREEZE_DELEGATE,
                frozen as u8,
            ],
        };
        self.send(&[ix], &[authority])
    }
}

/// mpl-core instruction discriminators / enum encodings used by the harness
/// (mpl-core 0.12.1 `generated/{instructions,types}`).
pub mod mpl_core {
    use super::Pubkey;

    pub const CREATE_V1: u8 = 0;
    pub const UPDATE_COLLECTION_PLUGIN_V1: u8 = 7;
    pub const TRANSFER_V1: u8 = 14;
    pub const CREATE_COLLECTION_V2: u8 = 21;
    /// `Plugin::PermanentFreezeDelegate` variant index.
    pub const PLUGIN_PERMANENT_FREEZE_DELEGATE: u8 = 5;

    /// `PluginAuthority` encodings.
    const AUTH_OWNER: [u8; 1] = [1];
    const AUTH_UPDATE_AUTHORITY: [u8; 1] = [2];
    fn auth_address(out: &mut Vec<u8>, a: &Pubkey) {
        out.push(3);
        out.extend_from_slice(a.as_ref());
    }

    /// A `PluginAuthorityPair` (plugin + its authority).
    #[derive(Clone, Copy, Debug)]
    pub enum Plugin {
        /// `FreezeDelegate { frozen }`, owner-managed (authority Owner).
        FreezeDelegate { frozen: bool },
        /// `TransferDelegate {}` delegated to `to`.
        TransferDelegate { to: Pubkey },
        /// `Attributes { attribute_list: [] }` (harmless).
        Attributes,
        PermanentFreezeDelegate { frozen: bool },
        PermanentTransferDelegate,
        PermanentBurnDelegate,
    }

    impl Plugin {
        fn encode(&self, out: &mut Vec<u8>) {
            match *self {
                Plugin::FreezeDelegate { frozen } => {
                    out.extend_from_slice(&[1, frozen as u8, 1]);
                    out.extend_from_slice(&AUTH_OWNER);
                }
                Plugin::TransferDelegate { to } => {
                    out.extend_from_slice(&[3, 1]);
                    auth_address(out, &to);
                }
                Plugin::Attributes => {
                    out.extend_from_slice(&[6, 0, 0, 0, 0, 1]);
                    out.extend_from_slice(&AUTH_UPDATE_AUTHORITY);
                }
                Plugin::PermanentFreezeDelegate { frozen } => {
                    out.extend_from_slice(&[PLUGIN_PERMANENT_FREEZE_DELEGATE, frozen as u8, 1]);
                    out.extend_from_slice(&AUTH_UPDATE_AUTHORITY);
                }
                Plugin::PermanentTransferDelegate => {
                    out.extend_from_slice(&[7, 1]);
                    out.extend_from_slice(&AUTH_UPDATE_AUTHORITY);
                }
                Plugin::PermanentBurnDelegate => {
                    out.extend_from_slice(&[8, 1]);
                    out.extend_from_slice(&AUTH_UPDATE_AUTHORITY);
                }
            }
        }
    }

    /// `ExternalPluginAdapterInitInfo` variants used by the tests.
    #[derive(Clone, Copy, Debug)]
    pub enum Adapter {
        /// `Oracle` that can reject transfers (lifecycle check Transfer/CAN_REJECT).
        Oracle { base_address: Pubkey },
        /// `AppData` (data only, no lifecycle checks).
        AppData { data_authority: Pubkey },
    }

    impl Adapter {
        fn encode(&self, out: &mut Vec<u8>) {
            match *self {
                Adapter::Oracle { base_address } => {
                    out.push(1);
                    out.extend_from_slice(base_address.as_ref());
                    out.push(0); // init_plugin_authority: None
                    out.extend_from_slice(&1u32.to_le_bytes());
                    out.push(1); // HookableLifecycleEvent::Transfer
                    out.extend_from_slice(&4u32.to_le_bytes()); // CAN_REJECT
                    out.push(0); // base_address_config: None
                    out.push(0); // results_offset: None
                }
                Adapter::AppData { data_authority } => {
                    out.push(2);
                    auth_address(out, &data_authority);
                    out.push(0); // init_plugin_authority: None
                    out.push(0); // schema: None
                }
            }
        }
    }

    pub fn encode_plugins(out: &mut Vec<u8>, plugins: &[Plugin]) {
        if plugins.is_empty() {
            out.push(0);
            return;
        }
        out.push(1);
        out.extend_from_slice(&(plugins.len() as u32).to_le_bytes());
        for p in plugins {
            p.encode(out);
        }
    }

    pub fn encode_adapters(out: &mut Vec<u8>, adapters: &[Adapter]) {
        if adapters.is_empty() {
            out.push(0);
            return;
        }
        out.push(1);
        out.extend_from_slice(&(adapters.len() as u32).to_le_bytes());
        for a in adapters {
            a.encode(out);
        }
    }

    pub fn borsh_string(out: &mut Vec<u8>, s: &str) {
        out.extend_from_slice(&(s.len() as u32).to_le_bytes());
        out.extend_from_slice(s.as_bytes());
    }
}

/// The custom error code of a failed transaction, if any.
pub fn custom_error(res: &TxResult) -> Option<u32> {
    match res {
        Err(f) => match &f.err {
            TransactionError::InstructionError(_, InstructionError::Custom(c)) => Some(*c),
            _ => None,
        },
        Ok(_) => None,
    }
}

/// Assert the transaction failed with `code`, printing logs otherwise.
#[track_caller]
pub fn assert_custom_err(res: &TxResult, code: u32) {
    match res {
        Ok(m) => panic!("expected error {code}, tx succeeded. logs:\n{}", m.logs.join("\n")),
        Err(f) => assert_eq!(
            custom_error(res),
            Some(code),
            "unexpected error {:?}; logs:\n{}",
            f.err,
            f.meta.logs.join("\n")
        ),
    }
}

/// Unwrap a successful transaction, printing logs on failure.
#[track_caller]
pub fn ok(res: TxResult) -> TransactionMetadata {
    match res {
        Ok(m) => m,
        Err(f) => panic!("tx failed: {:?}\nlogs:\n{}", f.err, f.meta.logs.join("\n")),
    }
}

/// A host with a collection, an open sale and `n` deposited assets.
pub struct Fixture {
    pub env: Env,
    pub host: Keypair,
    pub payout: Pubkey,
    pub collection: Pubkey,
    pub event_id: [u8; 32],
    pub sale: Pubkey,
    pub assets: Vec<Pubkey>,
}

impl Fixture {
    pub fn new(price_lamports: u64, max_per_wallet: u16, n_assets: usize) -> Self {
        let mut env = Env::new();
        let host = env.funded(100 * LAMPORTS_PER_SOL);
        let collection = env.create_collection(&host);
        Self::in_env(env, host, collection, price_lamports, max_per_wallet, n_assets)
    }

    /// A sale by `host` on an existing `collection` inside `env`.
    pub fn in_env(
        mut env: Env,
        host: Keypair,
        collection: Pubkey,
        price_lamports: u64,
        max_per_wallet: u16,
        n_assets: usize,
    ) -> Self {
        // A fresh payout wallet with 0 lamports: its balance must equal exactly
        // the sum of prices paid (needs price >= rent-exempt minimum to be credited).
        let payout = Pubkey::new_unique();
        let event_id = client::event_id_from_server_id(&format!("evt-{}", Pubkey::new_unique()));
        let (sale, _) = client::find_sale_pda(&host.pubkey(), &event_id);
        ok(env.send(
            &[client::ix::create_sale(
                &host.pubkey(),
                &payout,
                &collection,
                event_id,
                price_lamports,
                max_per_wallet,
            )],
            &[&host],
        ));
        let mut f = Self {
            env,
            host,
            payout,
            collection,
            event_id,
            sale,
            assets: Vec::with_capacity(n_assets),
        };
        for i in 0..n_assets {
            let asset = f.mint_and_deposit(&format!("Ticket #{i}"));
            f.assets.push(asset);
        }
        f
    }

    /// Mint an asset to the host and deposit it into the sale.
    pub fn mint_and_deposit(&mut self, name: &str) -> Pubkey {
        let host = self.host.insecure_clone();
        let asset = self.env.create_asset(&host, &self.collection, &host.pubkey(), name);
        ok(self.env.send(
            &[client::ix::deposit(&host.pubkey(), &self.sale, &self.collection, &asset)],
            &[&host],
        ));
        asset
    }

    /// Buy at the current on-chain price (`max_price_lamports` = that price).
    pub fn buy(&mut self, buyer: &Keypair, asset: &Pubkey, order_id: &str) -> TxResult {
        let price = self.env.sale(&self.sale).price_lamports;
        self.buy_with_max(buyer, asset, order_id, price)
    }

    pub fn buy_with_max(&mut self, buyer: &Keypair, asset: &Pubkey, order_id: &str, max_price_lamports: u64) -> TxResult {
        let ix = client::ix::buy(
            &buyer.pubkey(),
            &self.sale,
            &self.payout,
            &self.collection,
            asset,
            client::order_ref_from_order_id(order_id).unwrap(),
            max_price_lamports,
        );
        self.env.send(&[ix], &[buyer])
    }

    pub fn update(&mut self, signer: &Keypair, price: Option<u64>, max: Option<u16>, paused: Option<bool>) -> TxResult {
        let ix = client::ix::update_sale(&signer.pubkey(), &self.sale, price, max, paused);
        self.env.send(&[ix], &[signer])
    }

    pub fn withdraw(&mut self, signer: &Keypair, asset: &Pubkey) -> TxResult {
        let ix = client::ix::withdraw(&signer.pubkey(), &self.sale, &self.collection, asset);
        self.env.send(&[ix], &[signer])
    }
}
