//! End-to-end behaviour of `timy_escrow` on litesvm with the real mpl-core binary.

use solana_signer::Signer;
use timy_escrow_client::{
    self as client, parse_events_from_logs, EscrowErrorCode as E, EscrowEvent, Pubkey,
};
use timy_escrow_tests::*;

const PRICE: u64 = LAMPORTS_PER_SOL / 10;
/// litesvm default: 5000 lamports per signature.
const FEE: u64 = 5_000;

fn code(e: E) -> u32 {
    e as u32
}

fn receipt_rent(env: &Env) -> u64 {
    env.svm
        .minimum_balance_for_rent_exemption(client::ReceiptAccount::LEN)
}

// ------------------------------------------------------------- create_sale

#[test]
fn create_sale_initialises_state() {
    let f = Fixture::new(PRICE, 3, 0);
    let s = f.env.sale(&f.sale);
    assert_eq!(s.host, f.host.pubkey());
    assert_eq!(s.payout, f.payout);
    assert_eq!(s.collection, f.collection);
    assert_eq!(s.event_id, f.event_id);
    assert_eq!(s.price_lamports, PRICE);
    assert_eq!(s.max_per_wallet, 3);
    assert_eq!((s.listed, s.sold, s.withdrawn, s.paused), (0, 0, 0, false));
    assert_eq!(s.bump, client::find_sale_pda(&f.host.pubkey(), &f.event_id).1);
    let acc = f.env.svm.get_account(&f.sale).unwrap();
    assert_eq!(acc.owner, client::PROGRAM_ID);
    assert_eq!(acc.data.len(), client::SaleAccount::LEN);
}

#[test]
fn create_sale_rejects_collection_not_controlled_by_host() {
    let mut env = Env::new();
    let host = env.funded(10 * LAMPORTS_PER_SOL);
    let stranger = env.funded(10 * LAMPORTS_PER_SOL);
    let foreign = env.create_collection(&stranger);
    let event_id = client::event_id_from_server_id("evt-foreign");
    let res = env.send(
        &[client::ix::create_sale(&host.pubkey(), &Pubkey::new_unique(), &foreign, event_id, PRICE, 0)],
        &[&host],
    );
    assert_custom_err(&res, code(E::NotHost));
    assert!(env.svm.get_account(&client::find_sale_pda(&host.pubkey(), &event_id).0).is_none());
}

#[test]
fn create_sale_rejects_non_collection_accounts() {
    let mut env = Env::new();
    let host = env.funded(10 * LAMPORTS_PER_SOL);
    let collection = env.create_collection(&host);
    let asset = env.create_asset(&host, &collection, &host.pubkey(), "x");
    let payout = Pubkey::new_unique();

    // An mpl-core AssetV1 (key byte 1) is not a CollectionV1.
    let res = env.send(
        &[client::ix::create_sale(&host.pubkey(), &payout, &asset, [1; 32], PRICE, 0)],
        &[&host],
    );
    assert_custom_err(&res, code(E::InvalidCollection));

    // A system-owned account.
    let res = env.send(
        &[client::ix::create_sale(&host.pubkey(), &payout, &host.pubkey(), [2; 32], PRICE, 0)],
        &[&host],
    );
    assert_custom_err(&res, code(E::InvalidCollection));

    // Fake CollectionV1 bytes with the host as authority, but not owned by mpl-core.
    let fake = Pubkey::new_unique();
    let mut data = vec![5u8];
    data.extend_from_slice(host.pubkey().as_ref());
    data.extend_from_slice(&[0; 16]);
    env.svm
        .set_account(
            fake,
            solana_account::Account {
                lamports: LAMPORTS_PER_SOL,
                data,
                owner: client::PROGRAM_ID,
                executable: false,
                rent_epoch: 0,
            },
        )
        .unwrap();
    let res = env.send(
        &[client::ix::create_sale(&host.pubkey(), &payout, &fake, [3; 32], PRICE, 0)],
        &[&host],
    );
    assert_custom_err(&res, code(E::InvalidCollection));
}

#[test]
fn create_sale_twice_for_same_event_fails() {
    let mut f = Fixture::new(PRICE, 0, 0);
    let host = f.host.insecure_clone();
    let res = f.env.send(
        &[client::ix::create_sale(&host.pubkey(), &f.payout, &f.collection, f.event_id, 1, 0)],
        &[&host],
    );
    assert!(res.is_err(), "re-init of an existing Sale must fail");
    assert_eq!(f.env.sale(&f.sale).price_lamports, PRICE);
}

// ----------------------------------------------------------------- deposit

#[test]
fn deposit_moves_custody_to_sale_pda_and_emits_event() {
    let mut f = Fixture::new(PRICE, 0, 0);
    let host = f.host.insecure_clone();
    let asset = f.env.create_asset(&host, &f.collection, &host.pubkey(), "T");
    let meta = ok(f.env.send(
        &[client::ix::deposit(&host.pubkey(), &f.sale, &f.collection, &asset)],
        &[&host],
    ));
    assert_eq!(f.env.core_owner(&asset), f.sale);
    assert_eq!(f.env.sale(&f.sale).listed, 1);
    assert_eq!(
        parse_events_from_logs(&meta.logs).unwrap(),
        vec![EscrowEvent::Deposited(client::TicketDeposited {
            sale: f.sale,
            asset,
            listed: 1
        })]
    );
}

#[test]
fn deposit_rejects_wrong_collection_and_non_host() {
    let mut f = Fixture::new(PRICE, 0, 0);
    let host = f.host.insecure_clone();
    let other_collection = f.env.create_collection(&host);
    let other_asset = f.env.create_asset(&host, &other_collection, &host.pubkey(), "O");

    // Asset of another collection, sale's collection account.
    let res = f.env.send(
        &[client::ix::deposit(&host.pubkey(), &f.sale, &f.collection, &other_asset)],
        &[&host],
    );
    assert_custom_err(&res, code(E::WrongCollection));
    // Another collection account.
    let res = f.env.send(
        &[client::ix::deposit(&host.pubkey(), &f.sale, &other_collection, &other_asset)],
        &[&host],
    );
    assert_custom_err(&res, code(E::WrongCollection));

    // Non-host signer, even if it owns an asset of the collection.
    let mallory = f.env.funded(LAMPORTS_PER_SOL);
    let asset = f.env.create_asset(&host, &f.collection, &mallory.pubkey(), "M");
    let res = f.env.send(
        &[client::ix::deposit(&mallory.pubkey(), &f.sale, &f.collection, &asset)],
        &[&mallory],
    );
    assert_custom_err(&res, code(E::NotHost));
    assert_eq!(f.env.sale(&f.sale).listed, 0);
}

#[test]
fn deposit_rejects_non_core_asset() {
    let mut f = Fixture::new(PRICE, 0, 0);
    let host = f.host.insecure_clone();
    // The collection account itself is mpl-core owned but not an AssetV1.
    let res = f.env.send(
        &[client::ix::deposit(&host.pubkey(), &f.sale, &f.collection, &f.collection)],
        &[&host],
    );
    assert_custom_err(&res, code(E::InvalidAsset));
}

// --------------------------------------------------------------------- buy

#[test]
fn buy_pays_payout_and_delivers_asset_atomically() {
    let mut f = Fixture::new(PRICE, 0, 2);
    let buyer = f.env.funded(10 * LAMPORTS_PER_SOL);
    let asset = f.assets[0];
    let buyer_before = f.env.balance(&buyer.pubkey());
    let host_before = f.env.balance(&f.host.pubkey());
    assert_eq!(f.env.balance(&f.payout), 0);

    let order_id = "cm4qz8v1k0000abcd1234efgh";
    let meta = ok(f.buy(&buyer, &asset, order_id));

    // Lamports: payout gets exactly the price; buyer pays price + fee + receipt rent.
    assert_eq!(f.env.balance(&f.payout), PRICE);
    assert_eq!(
        f.env.balance(&buyer.pubkey()),
        buyer_before - PRICE - FEE - receipt_rent(&f.env)
    );
    assert_eq!(f.env.balance(&f.host.pubkey()), host_before);

    // Delivery + counters.
    assert_eq!(f.env.core_owner(&asset), buyer.pubkey());
    assert_eq!(f.env.core_owner(&f.assets[1]), f.sale);
    let s = f.env.sale(&f.sale);
    assert_eq!((s.listed, s.sold, s.withdrawn), (2, 1, 0));
    let (receipt, rbump) = client::find_receipt_pda(&f.sale, &buyer.pubkey());
    assert_eq!(
        f.env.receipt(&receipt).unwrap(),
        client::ReceiptAccount {
            sale: f.sale,
            buyer: buyer.pubkey(),
            count: 1,
            bump: rbump
        }
    );

    // Event.
    let events = parse_events_from_logs(&meta.logs).unwrap();
    assert_eq!(events.len(), 1, "logs:\n{}", meta.logs.join("\n"));
    let EscrowEvent::Purchased(ev) = &events[0] else {
        panic!("expected TicketPurchased, got {events:?}")
    };
    assert_eq!(
        *ev,
        client::TicketPurchased {
            sale: f.sale,
            event_id: f.event_id,
            asset,
            buyer: buyer.pubkey(),
            payout: f.payout,
            price_lamports: PRICE,
            order_ref: client::order_ref_from_order_id(order_id).unwrap(),
            sold: 1,
        }
    );
    assert_eq!(ev.order_id().as_deref(), Some(order_id));
}

#[test]
fn free_sale_moves_no_lamports_to_payout() {
    let mut f = Fixture::new(0, 1, 1);
    let buyer = f.env.funded(LAMPORTS_PER_SOL);
    let before = f.env.balance(&buyer.pubkey());
    let meta = ok(f.buy(&buyer, &f.assets[0].clone(), "free-order"));
    assert_eq!(f.env.balance(&f.payout), 0);
    assert_eq!(
        f.env.balance(&buyer.pubkey()),
        before - FEE - receipt_rent(&f.env)
    );
    assert_eq!(f.env.core_owner(&f.assets[0]), buyer.pubkey());
    let events = parse_events_from_logs(&meta.logs).unwrap();
    let [EscrowEvent::Purchased(ev)] = &events[..] else {
        panic!("one TicketPurchased expected")
    };
    assert_eq!(ev.price_lamports, 0);
}

#[test]
fn second_buy_of_same_asset_fails_and_moves_no_lamports() {
    let mut f = Fixture::new(PRICE, 0, 1);
    let asset = f.assets[0];
    let alice = f.env.funded(10 * LAMPORTS_PER_SOL);
    let bob = f.env.funded(10 * LAMPORTS_PER_SOL);
    ok(f.buy(&alice, &asset, "order-alice"));

    let bob_before = f.env.balance(&bob.pubkey());
    let payout_before = f.env.balance(&f.payout);
    let res = f.buy(&bob, &asset, "order-bob");
    assert_custom_err(&res, code(E::AssetNotInSale));
    // Only the network fee is charged for the failed tx; no price, no receipt rent.
    assert_eq!(f.env.balance(&bob.pubkey()), bob_before - FEE);
    assert_eq!(f.env.balance(&f.payout), payout_before);
    assert_eq!(f.env.core_owner(&asset), alice.pubkey());
    assert_eq!(f.env.sale(&f.sale).sold, 1);
    assert!(f.env.receipt(&client::find_receipt_pda(&f.sale, &bob.pubkey()).0).is_none());

    // The winner cannot buy it a second time either.
    let res = f.buy(&alice, &asset, "order-alice-2");
    assert_custom_err(&res, code(E::AssetNotInSale));
}

#[test]
fn buy_rejects_asset_never_deposited() {
    let mut f = Fixture::new(PRICE, 0, 1);
    let host = f.host.insecure_clone();
    let held_by_host = f.env.create_asset(&host, &f.collection, &host.pubkey(), "H");
    let buyer = f.env.funded(LAMPORTS_PER_SOL);
    let res = f.buy(&buyer, &held_by_host, "o1");
    assert_custom_err(&res, code(E::AssetNotInSale));
    assert_eq!(f.env.core_owner(&held_by_host), host.pubkey());
    assert_eq!(f.env.balance(&f.payout), 0);
}

#[test]
fn buy_rejects_wrong_collection() {
    let mut f = Fixture::new(PRICE, 0, 1);
    let host = f.host.insecure_clone();
    let buyer = f.env.funded(LAMPORTS_PER_SOL);

    // Second sale/collection (separate svm), with a deposited asset.
    let g = Fixture::new(PRICE, 0, 1);
    let foreign_asset = g.assets[0];
    let foreign_collection = g.collection;
    // Clone g's mpl-core accounts into f's svm so they exist there.
    for key in [foreign_asset, foreign_collection] {
        let acc = g.env.svm.get_account(&key).unwrap();
        f.env.svm.set_account(key, acc).unwrap();
    }

    // Collection account other than sale.collection → has_one fails.
    let ix = client::ix::buy(
        &buyer.pubkey(),
        &f.sale,
        &f.payout,
        &foreign_collection,
        &f.assets[0],
        [0; 32],
        PRICE,
    );
    assert_custom_err(&f.env.send(&[ix], &[&buyer]), code(E::WrongCollection));

    // Right collection account, asset belonging to another collection.
    let other = f.env.create_collection(&host);
    let stray = f.env.create_asset(&host, &other, &host.pubkey(), "S");
    let res = f.buy(&buyer, &stray, "o");
    assert_custom_err(&res, code(E::WrongCollection));
    assert_eq!(f.env.balance(&f.payout), 0);
}

#[test]
fn buy_rejects_wrong_payout_account() {
    let mut f = Fixture::new(PRICE, 0, 1);
    let buyer = f.env.funded(LAMPORTS_PER_SOL);
    let thief = Pubkey::new_unique();
    let ix = client::ix::buy(&buyer.pubkey(), &f.sale, &thief, &f.collection, &f.assets[0], [0; 32], PRICE);
    let res = f.env.send(&[ix], &[&buyer]);
    // Anchor ConstraintHasOne (2001).
    assert_eq!(custom_error(&res), Some(2001));
    assert_eq!(f.env.balance(&thief), 0);
}

#[test]
fn buy_rejects_fake_mpl_core_program() {
    let mut f = Fixture::new(PRICE, 0, 1);
    let buyer = f.env.funded(LAMPORTS_PER_SOL);
    let mut ix = client::ix::buy(&buyer.pubkey(), &f.sale, &f.payout, &f.collection, &f.assets[0], [0; 32], PRICE);
    ix.accounts[6].pubkey = client::SYSTEM_PROGRAM_ID;
    // Anchor ConstraintAddress (2012).
    assert_eq!(custom_error(&f.env.send(&[ix], &[&buyer])), Some(2012));
}

#[test]
fn paused_sale_rejects_buy_until_unpaused() {
    let mut f = Fixture::new(PRICE, 0, 1);
    let host = f.host.insecure_clone();
    let buyer = f.env.funded(LAMPORTS_PER_SOL);
    ok(f.update(&host, None, None, Some(true)));
    assert!(f.env.sale(&f.sale).paused);
    assert_custom_err(&f.buy(&buyer, &f.assets[0].clone(), "o1"), code(E::Paused));
    assert_eq!(f.env.balance(&f.payout), 0);

    ok(f.update(&host, None, None, Some(false)));
    ok(f.buy(&buyer, &f.assets[0].clone(), "o1"));
}

#[test]
fn wallet_limit_is_enforced_per_buyer() {
    let mut f = Fixture::new(PRICE, 1, 3);
    let host = f.host.insecure_clone();
    let alice = f.env.funded(10 * LAMPORTS_PER_SOL);
    let bob = f.env.funded(10 * LAMPORTS_PER_SOL);
    let [a0, a1, a2] = f.assets[..] else { unreachable!() };

    ok(f.buy(&alice, &a0, "a-1"));
    let before = f.env.balance(&alice.pubkey());
    assert_custom_err(&f.buy(&alice, &a1, "a-2"), code(E::WalletLimitReached));
    assert_eq!(f.env.balance(&alice.pubkey()), before - FEE);
    assert_eq!(f.env.core_owner(&a1), f.sale);

    // Other wallets are unaffected.
    ok(f.buy(&bob, &a1, "b-1"));

    // Raising the limit lets alice buy again; receipt is reused (no new rent).
    ok(f.update(&host, None, Some(2), None));
    let before = f.env.balance(&alice.pubkey());
    ok(f.buy(&alice, &a2, "a-3"));
    assert_eq!(f.env.balance(&alice.pubkey()), before - PRICE - FEE);
    let receipt = f.env.receipt(&client::find_receipt_pda(&f.sale, &alice.pubkey()).0).unwrap();
    assert_eq!(receipt.count, 2);
    assert_eq!(f.env.sale(&f.sale).sold, 3);
    assert_eq!(f.env.balance(&f.payout), 3 * PRICE);
}

#[test]
fn unlimited_wallet_can_buy_many() {
    let mut f = Fixture::new(PRICE, 0, 3);
    let alice = f.env.funded(10 * LAMPORTS_PER_SOL);
    for (i, a) in f.assets.clone().iter().enumerate() {
        ok(f.buy(&alice, a, &format!("o{i}")));
    }
    let receipt = f.env.receipt(&client::find_receipt_pda(&f.sale, &alice.pubkey()).0).unwrap();
    assert_eq!(receipt.count, 3);
}

#[test]
fn insufficient_funds_fails_atomically() {
    let mut f = Fixture::new(PRICE, 0, 1);
    let asset = f.assets[0];
    // Enough for the fee and the receipt rent, not for the price.
    let poor = f.env.funded(FEE + receipt_rent(&f.env) + PRICE / 2);
    let before = f.env.balance(&poor.pubkey());
    let res = f.buy(&poor, &asset, "poor");
    // System program `InsufficientFunds` (custom 1) inside the payment CPI,
    // after the receipt was already initialised in the same instruction.
    assert_eq!(custom_error(&res), Some(1));
    assert_eq!(f.env.balance(&poor.pubkey()), before - FEE);
    assert_eq!(f.env.balance(&f.payout), 0);
    assert_eq!(f.env.core_owner(&asset), f.sale);
    assert_eq!(f.env.sale(&f.sale).sold, 0);
    assert!(f.env.receipt(&client::find_receipt_pda(&f.sale, &poor.pubkey()).0).is_none());
}

#[test]
fn failed_asset_transfer_reverts_payment() {
    // Payment CPI succeeds, then the mpl-core transfer CPI fails → nothing is
    // committed. `create_sale` refuses collections with a PermanentFreezeDelegate,
    // so the fault is injected by overwriting the sale's collection account
    // with a real mpl-core collection (same authority) carrying a frozen one.
    let mut f = Fixture::new(PRICE, 0, 1);
    let host = f.host.insecure_clone();
    let collection = f.collection;
    let frozen = f
        .env
        .create_collection_with(&host, &[mpl_core::Plugin::PermanentFreezeDelegate { frozen: true }], &[])
        .expect("collection with PermanentFreezeDelegate");
    let frozen_acc = f.env.svm.get_account(&frozen).unwrap();
    f.env.svm.set_account(collection, frozen_acc).unwrap();

    let buyer = f.env.funded(10 * LAMPORTS_PER_SOL);
    let before = f.env.balance(&buyer.pubkey());
    let res = f.buy(&buyer, &f.assets[0].clone(), "frozen");
    let err = res.as_ref().expect_err("transfer of a frozen asset must fail");
    let logs = err.meta.logs.join("\n");
    assert!(
        logs.contains("Program 11111111111111111111111111111111 success"),
        "payment leg should have executed before the failing CPI:\n{logs}"
    );
    assert!(logs.contains(&format!("Program {} failed", client::MPL_CORE_ID)), "{logs}");
    assert_eq!(f.env.balance(&buyer.pubkey()), before - FEE);
    assert_eq!(f.env.balance(&f.payout), 0);
    assert_eq!(f.env.core_owner(&f.assets[0]), f.sale);
    assert_eq!(f.env.sale(&f.sale).sold, 0);

    // Unfreezing makes the very same purchase succeed.
    ok(f.env.set_collection_frozen(&host, &collection, false));
    ok(f.buy(&buyer, &f.assets[0].clone(), "frozen"));
    assert_eq!(f.env.balance(&f.payout), PRICE);
}

#[test]
fn buyers_contend_for_limited_inventory() {
    // 6 buyers (limit 1 each) take turns trying every asset. litesvm executes
    // transactions sequentially, so this models the *outcome* of a race (every
    // loser lands and fails on-chain); the real concurrent race runs in
    // e2e/src/bin/loadgen.rs against solana-test-validator.
    let mut f = Fixture::new(PRICE, 1, 3);
    let buyers: Vec<_> = (0..6).map(|_| f.env.funded(LAMPORTS_PER_SOL)).collect();
    let mut wins = 0;
    let (mut not_in_sale, mut limit_hits) = (0, 0);
    for (i, b) in buyers.iter().enumerate() {
        let mut won = false;
        for a in f.assets.clone() {
            let res = f.buy(b, &a, &format!("o{i}"));
            match (won, custom_error(&res)) {
                (false, None) => {
                    ok(res);
                    won = true;
                    wins += 1;
                }
                // After a win the per-wallet limit stops every further attempt,
                // even on assets still held by the sale.
                (true, Some(c)) if c == code(E::WalletLimitReached) => limit_hits += 1,
                (true, Some(c)) if c == code(E::AssetNotInSale) => not_in_sale += 1,
                (false, Some(c)) if c == code(E::AssetNotInSale) => not_in_sale += 1,
                other => panic!("unexpected outcome {other:?} for buyer {i}"),
            }
        }
    }
    assert_eq!(wins, 3);
    assert!(limit_hits > 0, "the winner's follow-up attempts must hit the limit");
    assert!(not_in_sale > 0, "losers must fail with AssetNotInSale");
    assert_eq!(f.env.sale(&f.sale).sold, 3);
    assert_eq!(f.env.balance(&f.payout), 3 * PRICE);
    let owners: std::collections::HashSet<_> = f.assets.iter().map(|a| f.env.core_owner(a)).collect();
    assert_eq!(owners.len(), 3);
    assert!(!owners.contains(&f.sale));
    for b in &buyers {
        let r = f.env.receipt(&client::find_receipt_pda(&f.sale, &b.pubkey()).0);
        assert!(r.map_or(0, |r| r.count) <= 1);
    }
}

// ------------------------------------------------------ update / withdraw

#[test]
fn update_sale_changes_price_and_is_host_only() {
    let mut f = Fixture::new(PRICE, 0, 1);
    let host = f.host.insecure_clone();
    let mallory = f.env.funded(LAMPORTS_PER_SOL);
    assert_custom_err(&f.update(&mallory, Some(1), Some(9), Some(true)), code(E::NotHost));
    let s = f.env.sale(&f.sale);
    assert_eq!((s.price_lamports, s.max_per_wallet, s.paused), (PRICE, 0, false));

    ok(f.update(&host, Some(2 * PRICE), None, None));
    let s = f.env.sale(&f.sale);
    assert_eq!((s.price_lamports, s.max_per_wallet, s.paused), (2 * PRICE, 0, false));

    let buyer = f.env.funded(LAMPORTS_PER_SOL);
    ok(f.buy(&buyer, &f.assets[0].clone(), "o"));
    assert_eq!(f.env.balance(&f.payout), 2 * PRICE);
}

#[test]
fn withdraw_returns_asset_to_host() {
    let mut f = Fixture::new(PRICE, 0, 2);
    let host = f.host.insecure_clone();
    let asset = f.assets[1];
    let meta = ok(f.withdraw(&host, &asset));
    assert_eq!(f.env.core_owner(&asset), host.pubkey());
    let s = f.env.sale(&f.sale);
    assert_eq!((s.listed, s.sold, s.withdrawn), (2, 0, 1));
    assert_eq!(
        parse_events_from_logs(&meta.logs).unwrap(),
        vec![EscrowEvent::Withdrawn(client::TicketWithdrawn {
            sale: f.sale,
            asset,
            withdrawn: 1
        })]
    );

    // Gone from the sale: neither withdrawable again nor buyable.
    assert_custom_err(&f.withdraw(&host, &asset), code(E::AssetNotInSale));
    let buyer = f.env.funded(LAMPORTS_PER_SOL);
    assert_custom_err(&f.buy(&buyer, &asset, "o"), code(E::AssetNotInSale));

    // Can be re-deposited.
    ok(f.env.send(
        &[client::ix::deposit(&host.pubkey(), &f.sale, &f.collection, &asset)],
        &[&host],
    ));
    assert_eq!(f.env.core_owner(&asset), f.sale);
    assert_eq!(f.env.sale(&f.sale).listed, 3);
}

#[test]
fn withdraw_is_host_only_and_cannot_take_sold_assets() {
    let mut f = Fixture::new(PRICE, 0, 2);
    let host = f.host.insecure_clone();
    let mallory = f.env.funded(LAMPORTS_PER_SOL);
    assert_custom_err(&f.withdraw(&mallory, &f.assets[0].clone()), code(E::NotHost));
    assert_eq!(f.env.core_owner(&f.assets[0]), f.sale);

    let buyer = f.env.funded(LAMPORTS_PER_SOL);
    ok(f.buy(&buyer, &f.assets[0].clone(), "o"));
    assert_custom_err(&f.withdraw(&host, &f.assets[0].clone()), code(E::AssetNotInSale));
    assert_eq!(f.env.core_owner(&f.assets[0]), buyer.pubkey());
}

#[test]
fn sale_pda_with_forged_seeds_is_rejected() {
    // A Sale-shaped account at a non-PDA address owned by the program must not
    // pass the seeds constraint.
    let mut f = Fixture::new(PRICE, 0, 1);
    let host = f.host.insecure_clone();
    let real = f.env.svm.get_account(&f.sale).unwrap();
    let forged = Pubkey::new_unique();
    f.env.svm.set_account(forged, real).unwrap();
    let ix = client::ix::withdraw(&host.pubkey(), &forged, &f.collection, &f.assets[0]);
    // Anchor ConstraintSeeds (2006).
    assert_eq!(custom_error(&f.env.send(&[ix], &[&host])), Some(2006));
}

// ------------------------------------------------------------ price bound

#[test]
fn buy_rejects_price_raised_after_quote_and_moves_no_lamports() {
    let mut f = Fixture::new(PRICE, 0, 2);
    let host = f.host.insecure_clone();
    let buyer = f.env.funded(10 * LAMPORTS_PER_SOL);
    let asset = f.assets[0];

    // The buyer was quoted PRICE; the host front-runs with a 50x increase.
    ok(f.update(&host, Some(50 * PRICE), None, None));
    let before = f.env.balance(&buyer.pubkey());
    let res = f.buy_with_max(&buyer, &asset, "quoted", PRICE);
    assert_custom_err(&res, code(E::PriceChanged));
    assert_eq!(f.env.balance(&buyer.pubkey()), before - FEE);
    assert_eq!(f.env.balance(&f.payout), 0);
    assert_eq!(f.env.core_owner(&asset), f.sale);
    assert_eq!(f.env.sale(&f.sale).sold, 0);
    assert!(f.env.receipt(&client::find_receipt_pda(&f.sale, &buyer.pubkey()).0).is_none());

    // A price at the bound is accepted …
    ok(f.update(&host, Some(PRICE), None, None));
    ok(f.buy_with_max(&buyer, &asset, "quoted", PRICE));
    assert_eq!(f.env.balance(&f.payout), PRICE);

    // … and a price *below* the bound charges the lower on-chain price.
    ok(f.update(&host, Some(PRICE / 2), None, None));
    let payout_before = f.env.balance(&f.payout);
    ok(f.buy_with_max(&buyer, &f.assets[1].clone(), "quoted-2", PRICE));
    assert_eq!(f.env.balance(&f.payout), payout_before + PRICE / 2);
}

// ------------------------------------------------------------- free sales

#[test]
fn free_sale_requires_a_wallet_limit() {
    let mut env = Env::new();
    let host = env.funded(10 * LAMPORTS_PER_SOL);
    let collection = env.create_collection(&host);
    let event_id = client::event_id_from_server_id("evt-free");
    let res = env.send(
        &[client::ix::create_sale(&host.pubkey(), &Pubkey::new_unique(), &collection, event_id, 0, 0)],
        &[&host],
    );
    assert_custom_err(&res, code(E::FreeSaleNeedsLimit));
    assert!(env.svm.get_account(&client::find_sale_pda(&host.pubkey(), &event_id).0).is_none());

    // update_sale validates the *resulting* state.
    let mut f = Fixture::in_env(env, host.insecure_clone(), collection, PRICE, 0, 1);
    assert_custom_err(&f.update(&host, Some(0), None, None), code(E::FreeSaleNeedsLimit));
    assert_eq!(f.env.sale(&f.sale).price_lamports, PRICE);
    ok(f.update(&host, Some(0), Some(1), None));
    assert_custom_err(&f.update(&host, None, Some(0), None), code(E::FreeSaleNeedsLimit));
    assert_custom_err(&f.update(&host, None, Some(0), Some(true)), code(E::FreeSaleNeedsLimit));
    let s = f.env.sale(&f.sale);
    assert_eq!((s.price_lamports, s.max_per_wallet, s.paused), (0, 1, false));
    // Paid + unlimited stays allowed.
    ok(f.update(&host, Some(PRICE), Some(0), None));
}

#[test]
fn one_wallet_cannot_drain_a_free_sale() {
    let mut f = Fixture::new(0, 1, 3);
    let bot = f.env.funded(LAMPORTS_PER_SOL);
    let [a0, a1, a2] = f.assets[..] else { unreachable!() };
    // Pack three buys into one transaction: the 2nd hits the limit → all revert.
    let ixs: Vec<_> = [a0, a1, a2]
        .iter()
        .enumerate()
        .map(|(i, a)| {
            client::ix::buy(
                &bot.pubkey(),
                &f.sale,
                &f.payout,
                &f.collection,
                a,
                client::order_ref_from_order_id(&format!("bot-{i}")).unwrap(),
                0,
            )
        })
        .collect();
    assert_custom_err(&f.env.send(&ixs, &[&bot]), code(E::WalletLimitReached));
    assert!(f.assets.iter().all(|a| f.env.core_owner(a) == f.sale));
    ok(f.buy(&bot, &a0, "bot-single"));
    assert_custom_err(&f.buy(&bot, &a1, "bot-again"), code(E::WalletLimitReached));
    assert_eq!(f.env.sale(&f.sale).sold, 1);
}

// --------------------------------------------------------- Sale squatting

#[test]
fn sale_pda_is_bound_to_the_host() {
    let mut env = Env::new();
    let host = env.funded(10 * LAMPORTS_PER_SOL);
    let squatter = env.funded(10 * LAMPORTS_PER_SOL);
    let host_collection = env.create_collection(&host);
    let squatter_collection = env.create_collection(&squatter);
    let event_id = client::event_id_from_server_id("evt-public-id");

    // The squatter front-runs with the same public event id …
    ok(env.send(
        &[client::ix::create_sale(&squatter.pubkey(), &squatter.pubkey(), &squatter_collection, event_id, 1, 0)],
        &[&squatter],
    ));
    // … which lands on *its own* PDA; the host's sale is still creatable.
    let payout = Pubkey::new_unique();
    ok(env.send(
        &[client::ix::create_sale(&host.pubkey(), &payout, &host_collection, event_id, PRICE, 0)],
        &[&host],
    ));
    let (host_sale, _) = client::find_sale_pda(&host.pubkey(), &event_id);
    let (squat_sale, _) = client::find_sale_pda(&squatter.pubkey(), &event_id);
    assert_ne!(host_sale, squat_sale);
    let s = env.sale(&host_sale);
    assert_eq!((s.host, s.payout, s.collection), (host.pubkey(), payout, host_collection));
    assert_eq!(env.sale(&squat_sale).host, squatter.pubkey());

    // A Sale account cannot be passed under another host's seeds: the host's
    // instructions against the squatter's PDA fail the seeds check.
    let ix = client::ix::update_sale(&host.pubkey(), &squat_sale, Some(1), None, None);
    assert!(env.send(&[ix], &[&host]).is_err());
}

// ------------------------------------------------------- forbidden plugins

#[test]
fn create_sale_rejects_collections_with_clawback_or_veto_plugins() {
    use mpl_core::{Adapter, Plugin};
    let mut env = Env::new();
    let host = env.funded(100 * LAMPORTS_PER_SOL);
    let oracle = Adapter::Oracle { base_address: Pubkey::new_unique() };
    let cases: Vec<(&str, Vec<Plugin>, Vec<Adapter>)> = vec![
        ("PermanentTransferDelegate", vec![Plugin::PermanentTransferDelegate], vec![]),
        ("PermanentBurnDelegate", vec![Plugin::PermanentBurnDelegate], vec![]),
        ("PermanentFreezeDelegate", vec![Plugin::PermanentFreezeDelegate { frozen: false }], vec![]),
        ("Oracle", vec![], vec![oracle]),
        ("mixed", vec![Plugin::Attributes, Plugin::PermanentBurnDelegate], vec![]),
    ];
    for (i, (name, plugins, adapters)) in cases.into_iter().enumerate() {
        let collection = env
            .create_collection_with(&host, &plugins, &adapters)
            .unwrap_or_else(|e| panic!("{name}: create collection: {:?}", e.err));
        let event_id = [i as u8 + 1; 32];
        let res = env.send(
            &[client::ix::create_sale(&host.pubkey(), &Pubkey::new_unique(), &collection, event_id, PRICE, 0)],
            &[&host],
        );
        assert_eq!(custom_error(&res), Some(code(E::ForbiddenPlugin)), "{name}");
        assert!(env.svm.get_account(&client::find_sale_pda(&host.pubkey(), &event_id).0).is_none());
    }

    // Harmless plugins (Attributes) and data-only adapters (AppData) are fine,
    // and the registry parser walks real mpl-core bytes for both.
    let collection = env
        .create_collection_with(
            &host,
            &[Plugin::Attributes],
            &[Adapter::AppData { data_authority: Pubkey::new_unique() }],
        )
        .expect("collection with harmless plugins");
    let mut f = Fixture::in_env(env, host, collection, PRICE, 0, 1);
    let buyer = f.env.funded(LAMPORTS_PER_SOL);
    ok(f.buy(&buyer, &f.assets[0].clone(), "ok"));
}

#[test]
fn deposit_rejects_assets_with_permanent_delegates() {
    use mpl_core::Plugin;
    let mut f = Fixture::new(PRICE, 0, 0);
    let host = f.host.insecure_clone();
    for plugin in [
        Plugin::PermanentTransferDelegate,
        Plugin::PermanentBurnDelegate,
        Plugin::PermanentFreezeDelegate { frozen: false },
    ] {
        let asset = f.env.create_asset_with(&host, &f.collection, &host.pubkey(), "P", &[plugin]);
        let res = f.env.send(
            &[client::ix::deposit(&host.pubkey(), &f.sale, &f.collection, &asset)],
            &[&host],
        );
        assert_eq!(custom_error(&res), Some(code(E::ForbiddenPlugin)), "{plugin:?}");
        assert_eq!(f.env.core_owner(&asset), host.pubkey());
    }
    // Owner-managed plugins are reset by mpl-core on transfer and are accepted.
    let asset = f
        .env
        .create_asset_with(&host, &f.collection, &host.pubkey(), "A", &[Plugin::Attributes, Plugin::FreezeDelegate { frozen: false }]);
    ok(f.env.send(
        &[client::ix::deposit(&host.pubkey(), &f.sale, &f.collection, &asset)],
        &[&host],
    ));
    assert_eq!(f.env.sale(&f.sale).listed, 1);
}

#[test]
fn deposit_rejects_assets_the_host_moves_only_as_transfer_delegate() {
    use mpl_core::Plugin;
    let mut f = Fixture::new(PRICE, 0, 0);
    let host = f.host.insecure_clone();
    let victim = f.env.funded(LAMPORTS_PER_SOL);
    // An asset owned by someone else that names the host as TransferDelegate:
    // mpl-core would accept the host as TransferV1 authority.
    let asset = f.env.create_asset_with(
        &host,
        &f.collection,
        &victim.pubkey(),
        "V",
        &[Plugin::TransferDelegate { to: host.pubkey() }],
    );
    let res = f.env.send(
        &[client::ix::deposit(&host.pubkey(), &f.sale, &f.collection, &asset)],
        &[&host],
    );
    assert_custom_err(&res, code(E::AssetNotOwnedByHost));
    assert_eq!(f.env.core_owner(&asset), victim.pubkey());
    assert_eq!(f.env.sale(&f.sale).listed, 0);

    // Sanity: the delegate path itself is live in mpl-core (the host *can*
    // move it directly), so the program check is what stops the deposit.
    let elsewhere = Pubkey::new_unique();
    ok(f.env.core_transfer(&host, &asset, &f.collection, &elsewhere));
    assert_eq!(f.env.core_owner(&asset), elsewhere);
}

// ------------------------------------------------------- remaining errors

#[test]
fn create_sale_rejects_default_payout() {
    let mut env = Env::new();
    let host = env.funded(10 * LAMPORTS_PER_SOL);
    let collection = env.create_collection(&host);
    let event_id = [42; 32];
    let res = env.send(
        &[client::ix::create_sale(&host.pubkey(), &Pubkey::default(), &collection, event_id, PRICE, 0)],
        &[&host],
    );
    // Anchor ConstraintRaw (2003).
    assert_eq!(custom_error(&res), Some(2003));
    assert!(env.svm.get_account(&client::find_sale_pda(&host.pubkey(), &event_id).0).is_none());
}

#[test]
fn second_sale_on_same_collection_cannot_touch_first_sales_assets() {
    // Same host, same collection, two sales; B is much cheaper.
    let mut a = Fixture::new(PRICE, 0, 1);
    let host = a.host.insecure_clone();
    let event_b = client::event_id_from_server_id("evt-b");
    let (sale_b, _) = client::find_sale_pda(&host.pubkey(), &event_b);
    ok(a.env.send(
        &[client::ix::create_sale(&host.pubkey(), &a.payout, &a.collection, event_b, 1, 0)],
        &[&host],
    ));
    let asset = a.assets[0];
    let buyer = a.env.funded(LAMPORTS_PER_SOL);
    let before = a.env.balance(&buyer.pubkey());

    let ix = client::ix::buy(
        &buyer.pubkey(),
        &sale_b,
        &a.payout,
        &a.collection,
        &asset,
        client::order_ref_from_order_id("cheap").unwrap(),
        1,
    );
    assert_custom_err(&a.env.send(&[ix], &[&buyer]), code(E::AssetNotInSale));
    let ix = client::ix::withdraw(&host.pubkey(), &sale_b, &a.collection, &asset);
    assert_custom_err(&a.env.send(&[ix], &[&host]), code(E::AssetNotInSale));

    assert_eq!(a.env.core_owner(&asset), a.sale);
    assert_eq!(a.env.sale(&a.sale).sold, 0);
    assert_eq!((a.env.sale(&sale_b).sold, a.env.sale(&sale_b).withdrawn), (0, 0));
    assert_eq!(a.env.balance(&buyer.pubkey()), before - FEE);
    assert_eq!(a.env.balance(&a.payout), 0);
}

#[test]
fn counter_overflow_fails_with_math_overflow_and_changes_nothing() {
    let mut f = Fixture::new(PRICE, 0, 1);
    // Sale layout: disc(8) host payout collection event_id (4*32) price(8)
    // max_per_wallet(2) listed(4) sold(4) …
    const SOLD_OFFSET: usize = 8 + 32 * 4 + 8 + 2 + 4;
    let mut acc = f.env.svm.get_account(&f.sale).unwrap();
    acc.data[SOLD_OFFSET..SOLD_OFFSET + 4].copy_from_slice(&u32::MAX.to_le_bytes());
    f.env.svm.set_account(f.sale, acc).unwrap();
    assert_eq!(f.env.sale(&f.sale).sold, u32::MAX);

    let buyer = f.env.funded(LAMPORTS_PER_SOL);
    let before = f.env.balance(&buyer.pubkey());
    assert_custom_err(&f.buy(&buyer, &f.assets[0].clone(), "of"), code(E::MathOverflow));
    assert_eq!(f.env.balance(&buyer.pubkey()), before - FEE);
    assert_eq!(f.env.balance(&f.payout), 0);
    assert_eq!(f.env.core_owner(&f.assets[0]), f.sale);
    assert!(f.env.receipt(&client::find_receipt_pda(&f.sale, &buyer.pubkey()).0).is_none());

    // Same for `listed` on deposit.
    const LISTED_OFFSET: usize = SOLD_OFFSET - 4;
    let mut acc = f.env.svm.get_account(&f.sale).unwrap();
    acc.data[LISTED_OFFSET..LISTED_OFFSET + 4].copy_from_slice(&u32::MAX.to_le_bytes());
    f.env.svm.set_account(f.sale, acc).unwrap();
    let host = f.host.insecure_clone();
    let asset = f.env.create_asset(&host, &f.collection, &host.pubkey(), "L");
    let res = f.env.send(
        &[client::ix::deposit(&host.pubkey(), &f.sale, &f.collection, &asset)],
        &[&host],
    );
    assert_custom_err(&res, code(E::MathOverflow));
    assert_eq!(f.env.core_owner(&asset), host.pubkey());
}

#[test]
fn buy_and_withdraw_reject_non_asset_accounts() {
    let mut f = Fixture::new(PRICE, 0, 1);
    let host = f.host.insecure_clone();
    let buyer = f.env.funded(LAMPORTS_PER_SOL);
    let collection = f.collection;
    assert_custom_err(&f.buy(&buyer, &collection, "x"), code(E::InvalidAsset));
    assert_custom_err(&f.withdraw(&host, &collection), code(E::InvalidAsset));
    assert_eq!(f.env.balance(&f.payout), 0);
}

#[test]
fn withdraw_rejects_asset_of_another_collection() {
    let mut f = Fixture::new(PRICE, 0, 1);
    let host = f.host.insecure_clone();
    let other = f.env.create_collection(&host);
    let stray = f.env.create_asset(&host, &other, &host.pubkey(), "S");
    assert_custom_err(&f.withdraw(&host, &stray), code(E::WrongCollection));
    // And the other collection's account instead of the sale's → has_one.
    let ix = client::ix::withdraw(&host.pubkey(), &f.sale, &other, &f.assets[0]);
    assert_custom_err(&f.env.send(&[ix], &[&host]), code(E::WrongCollection));
    assert_eq!(f.env.core_owner(&f.assets[0]), f.sale);
}
