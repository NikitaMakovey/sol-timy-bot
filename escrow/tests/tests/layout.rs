//! Cross-checks the hand-written client layouts against the Anchor program.

use anchor_lang::{AccountSerialize, Discriminator, InstructionData};
use timy_escrow_client as client;

#[test]
fn discriminators_match_anchor() {
    use client::discriminator as d;
    use timy_escrow::{events, instruction, state};
    assert_eq!(instruction::CreateSale::DISCRIMINATOR, d::CREATE_SALE);
    assert_eq!(instruction::UpdateSale::DISCRIMINATOR, d::UPDATE_SALE);
    assert_eq!(instruction::Deposit::DISCRIMINATOR, d::DEPOSIT);
    assert_eq!(instruction::Buy::DISCRIMINATOR, d::BUY);
    assert_eq!(instruction::Withdraw::DISCRIMINATOR, d::WITHDRAW);
    assert_eq!(events::TicketPurchased::DISCRIMINATOR, d::TICKET_PURCHASED);
    assert_eq!(events::TicketDeposited::DISCRIMINATOR, d::TICKET_DEPOSITED);
    assert_eq!(events::TicketWithdrawn::DISCRIMINATOR, d::TICKET_WITHDRAWN);
    assert_eq!(state::Sale::DISCRIMINATOR, d::SALE_ACCOUNT);
    assert_eq!(state::Receipt::DISCRIMINATOR, d::RECEIPT_ACCOUNT);
}

#[test]
fn account_sizes_match_anchor() {
    use anchor_lang::Space;
    assert_eq!(8 + timy_escrow::state::Sale::INIT_SPACE, client::SaleAccount::LEN);
    assert_eq!(8 + timy_escrow::state::Receipt::INIT_SPACE, client::ReceiptAccount::LEN);
}

fn ak(b: u8) -> anchor_lang::prelude::Pubkey {
    anchor_lang::prelude::Pubkey::new_from_array([b; 32])
}
fn ck(b: u8) -> client::Pubkey {
    client::Pubkey::new_from_array([b; 32])
}

#[test]
fn sale_account_roundtrip() {
    let sale = timy_escrow::state::Sale {
        host: ak(1),
        payout: ak(2),
        collection: ak(3),
        event_id: [4; 32],
        price_lamports: 123_456_789,
        max_per_wallet: 7,
        listed: 10,
        sold: 4,
        withdrawn: 1,
        paused: true,
        bump: 254,
    };
    let mut buf = Vec::new();
    sale.try_serialize(&mut buf).unwrap();
    let got = client::SaleAccount::try_from_bytes(&buf).unwrap();
    assert_eq!(
        got,
        client::SaleAccount {
            host: ck(1),
            payout: ck(2),
            collection: ck(3),
            event_id: [4; 32],
            price_lamports: 123_456_789,
            max_per_wallet: 7,
            listed: 10,
            sold: 4,
            withdrawn: 1,
            paused: true,
            bump: 254,
        }
    );
    assert_eq!(got.available(), 5);
}

#[test]
fn instruction_data_matches_anchor() {
    use timy_escrow::instruction as i;
    assert_eq!(
        client::ix::create_sale(&ck(1), &ck(2), &ck(3), [9; 32], 42, 3).data,
        i::CreateSale { event_id: [9; 32], price_lamports: 42, max_per_wallet: 3 }.data()
    );
    for (p, m, z) in [
        (None, None, None),
        (Some(1u64), Some(2u16), Some(false)),
        (Some(u64::MAX), None, Some(true)),
    ] {
        assert_eq!(
            client::ix::update_sale(&ck(1), &ck(2), p, m, z).data,
            i::UpdateSale { price_lamports: p, max_per_wallet: m, paused: z }.data()
        );
    }
    assert_eq!(
        client::ix::buy(&ck(1), &ck(2), &ck(3), &ck(4), &ck(5), [8; 32], 99).data,
        i::Buy { order_ref: [8; 32], max_price_lamports: 99 }.data()
    );
    assert_eq!(client::ix::deposit(&ck(1), &ck(2), &ck(3), &ck(4)).data, i::Deposit {}.data());
    assert_eq!(client::ix::withdraw(&ck(1), &ck(2), &ck(3), &ck(4)).data, i::Withdraw {}.data());
}

#[test]
fn event_bytes_match_anchor() {
    let ev = timy_escrow::events::TicketPurchased {
        sale: ak(1),
        event_id: [2; 32],
        asset: ak(3),
        buyer: ak(4),
        payout: ak(5),
        price_lamports: 77,
        order_ref: [6; 32],
        sold: 9,
    };
    let bytes = anchor_lang::Event::data(&ev);
    let Some(client::EscrowEvent::Purchased(p)) = client::decode_event(&bytes).unwrap() else {
        panic!()
    };
    assert_eq!((p.sale, p.asset, p.buyer, p.payout), (ck(1), ck(3), ck(4), ck(5)));
    assert_eq!((p.event_id, p.order_ref, p.price_lamports, p.sold), ([2; 32], [6; 32], 77, 9));
}

#[test]
fn error_codes_match_anchor() {
    use timy_escrow::error::EscrowError as P;
    use client::EscrowErrorCode as C;
    for (p, c) in [
        (P::Paused, C::Paused),
        (P::WrongCollection, C::WrongCollection),
        (P::AssetNotInSale, C::AssetNotInSale),
        (P::NotHost, C::NotHost),
        (P::WalletLimitReached, C::WalletLimitReached),
        (P::InvalidCollection, C::InvalidCollection),
        (P::InvalidAsset, C::InvalidAsset),
        (P::MathOverflow, C::MathOverflow),
        (P::PriceChanged, C::PriceChanged),
        (P::FreeSaleNeedsLimit, C::FreeSaleNeedsLimit),
        (P::ForbiddenPlugin, C::ForbiddenPlugin),
        (P::AssetNotOwnedByHost, C::AssetNotOwnedByHost),
    ] {
        assert_eq!(u32::from(p), c as u32);
        assert_eq!(C::from_code(c as u32), Some(c));
    }
    // Codes are append-only: the newest one is 6011 and nothing follows it.
    assert_eq!(C::from_code(6012), None);
}
