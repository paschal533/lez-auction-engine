//! What a finished flow must leave: `F` empty and released, every receipt rebuilt from the
//! bidder's keys and found in state, the private balances it implies, the engine invariants; that
//! no transaction of the flow names the holder or the bidder's private accounts; and that what
//! the bidder won can be spent.

use harness::{invariants, private::fee_inbox};
use lee::{AccountId, Actor, SenderPresentation};
use lee_core::native_token::NATIVE_TOKEN_PROGRAM_ID;
use sdk::{
    BidArgs,
    private::{
        Asset, Completed, Flight, FlowState, Funding, Held, OneTime, PrivateAccount, PrivateFee,
        PrivateHolder, PrivatePlan, Receipt, Start, Target, plan_deshield,
    },
};
use token_core::{TokenMsg, holding_seed};

use crate::{
    DESHIELDED, DESHIELDED_NATIVE,
    bench::{Bench, SHIELDED, SHIELDED_NATIVE, holding_of},
    driver::{INBOX_FEE, Payer, Sent, fresh},
    prover::{Charge, settle},
};

/// Whether `id`'s 32 bytes occur anywhere in `bytes`.
pub fn mentions(bytes: &[u8], id: AccountId) -> bool {
    bytes.windows(32).any(|window| window == id.value())
}

/// The receipt of `asset`; there is exactly one.
pub fn receipt(completed: &Completed, asset: Asset) -> &Receipt {
    let found: Vec<&Receipt> = completed
        .receipts
        .iter()
        .filter(|r| r.asset == asset)
        .collect();
    let [one] = found.as_slice() else {
        panic!("{} receipts of {asset:?}, not one", found.len());
    };
    one
}

/// `receipt` rebuilt from the bidder's keys: its owner is an alias of `P`, its holding the one the
/// key set derives for that owner, and the bidder's note of that holding is in state with what
/// the receipt says. A native receipt names `P` itself.
pub fn check_receipt(b: &Bench, receipt: &Receipt) {
    let p = b.p();
    assert_eq!(receipt.owner, p.blinded(&receipt.owner_alias), "the owner");
    assert_ne!(receipt.owner, p, "the owner is an alias");
    match receipt.asset {
        Asset::Native => {
            assert_eq!(receipt.definition, NATIVE_TOKEN_PROGRAM_ID);
            assert_eq!(receipt.holding, p, "a native receipt names P");
        }
        Asset::Stable | Asset::Collateral => {
            let definition = match receipt.asset {
                Asset::Stable => b.d.stable_def,
                Asset::Collateral | Asset::Native => b.w.collateral_def,
            };
            assert_eq!(receipt.definition, definition);
            let holding = b.public.holding(b.d.token, receipt.owner, definition);
            assert_eq!(receipt.holding, holding, "the key set derives the holding");
            let account = b
                .wallet
                .note(&b.w.chain, holding)
                .unwrap_or_else(|| panic!("no note of the {:?} receipt in state", receipt.asset));
            let state = holding_of(account, b.d.token);
            assert_eq!(
                (state.owner, state.definition, state.balance),
                (receipt.owner, definition, receipt.amount),
                "the reshielded holding"
            );
        }
    }
}

/// The end of a flow whose bid paid `paid` and received `received`: `F` holds nothing and is
/// released with the completed flow; the receipts are one per asset `F` held, each rebuilt and
/// found; the bidder's private stablecoin is what it shielded less `paid`, across the holding it
/// shielded into and the reshield; its private collateral is `received`; its private native
/// balance is what it shielded less everything `F` was charged and the three in-proof fees; the
/// engine invariants hold.
pub fn end(b: &Bench, state: &FlowState, completed: &Completed, paid: u128, received: u128) {
    let f = state.one_time.account;
    let held = b.held(f);
    assert_eq!(held, Held::default(), "F's three balances are zero");
    assert_eq!(
        state.release(&held).expect("an empty F is released"),
        *completed
    );
    for receipt in &completed.receipts {
        check_receipt(b, receipt);
    }
    let aliases: std::collections::BTreeSet<[u8; 32]> =
        completed.receipts.iter().map(|r| r.owner_alias).collect();
    assert_eq!(
        aliases.len(),
        completed.receipts.len(),
        "a fresh alias each"
    );

    let stable = receipt(completed, Asset::Stable);
    let left = DESHIELDED.checked_sub(paid).expect("paid from what F got");
    assert_eq!(stable.amount, left);
    let kept = b.private_token(b.h(), b.d.stable_def);
    assert_eq!(kept, SHIELDED - DESHIELDED, "the shielded holding");
    assert_eq!(
        kept.checked_add(stable.amount),
        SHIELDED.checked_sub(paid),
        "the bidder's private stablecoin"
    );
    let collateral: Vec<&Receipt> = completed
        .receipts
        .iter()
        .filter(|r| r.asset == Asset::Collateral)
        .collect();
    let private_collateral: u128 = collateral.iter().map(|r| r.amount).sum();
    assert_eq!(
        private_collateral, received,
        "the bidder's private collateral"
    );

    let native = receipt(completed, Asset::Native);
    let token_reshields = u128::try_from(collateral.len())
        .expect("few")
        .saturating_add(1);
    let charged_to_f = crate::driver::BID_RESERVE
        .checked_add(
            crate::driver::RESHIELD_RESERVE
                .checked_mul(token_reshields)
                .expect("fits"),
        )
        .expect("fits");
    assert_eq!(
        Some(native.amount),
        DESHIELDED_NATIVE.checked_sub(charged_to_f),
        "F reshields what its fees left"
    );
    let expected = SHIELDED_NATIVE
        .checked_sub(charged_to_f)
        .and_then(|left| left.checked_sub(3 * INBOX_FEE));
    assert_eq!(
        Some(b.private_native()),
        expected,
        "P's private native balance"
    );
    invariants::check(&b.w);
}

/// No transaction of the flow is signed or paid for by the holder's known public account, and
/// none names the holder, the bidder's private account, the holding it shielded into, or the
/// canonical address of a reshielded holding.
pub fn private_only(b: &Bench, journal: &[Sent], completed: &Completed) {
    let holder = b.holder.account();
    let mut hidden = vec![holder, b.p(), b.h()];
    hidden.extend(
        completed
            .receipts
            .iter()
            .filter(|r| r.asset != Asset::Native)
            .map(|r| r.holding),
    );
    for sent in journal {
        assert!(
            !sent.signers.contains(&holder),
            "the holder signs the {:?}",
            sent.flight
        );
        assert_ne!(
            sent.payer,
            Payer::Declared(holder),
            "the holder pays for the {:?}",
            sent.flight
        );
        for id in &hidden {
            assert!(
                !mentions(&sent.public, *id),
                "the {:?} names {id}",
                sent.flight
            );
        }
    }
}

/// The flights of `journal`, in order.
pub fn flights(journal: &[Sent]) -> Vec<Flight> {
    journal.iter().map(|sent| sent.flight).collect()
}

/// What the bidder won is usable: the collateral receipt's holding is deshielded to a fresh
/// public account, and the stablecoin receipt's holding funds a new flow's stablecoin deshield
/// (the SDK's own plan, from the holder with the receipt's owner alias); both settle.
pub fn spend_receipts(b: &mut Bench, completed: &Completed) {
    let collateral = receipt(completed, Asset::Collateral).clone();
    let (_, collector) = b.w.chain.key("collector");
    let plan = deshield_receipt(b, &collateral, collector);
    settle(
        &mut b.w.chain,
        &mut b.wallet,
        &b.keys,
        &plan,
        None,
        Charge::Exempt,
    )
    .unwrap_or_else(|err| panic!("the collateral receipt's deshield: {err} | {err:?}"));
    assert_eq!(b.w.collateral_balance(collector), collateral.amount);
    assert_eq!(b.private_token(collateral.holding, b.w.collateral_def), 0);

    let stable = receipt(completed, Asset::Stable).clone();
    let start = Start {
        from: PrivateHolder {
            keys: b.public.clone(),
            owner_alias: Some(stable.owner_alias),
        },
        target: Target::Private(b.public.clone()),
        one_time: OneTime::generate(),
        bid: BidArgs {
            bidder: AccountId::new([0; 32]),
            collateral_to: AccountId::new([0; 32]),
            collateral_def: b.w.collateral_def,
            position: b.position,
            nonce: 0,
            max_debt_in: 1,
            min_collateral_out: 0,
            now_ms: b.w.now_ms,
        },
        funding: Funding {
            stable: stable.amount,
            native: 1,
        },
        entropy: fresh(),
    };
    let (state, _) = FlowState::start(&b.d, &start, &[]).expect("a second flow starts");
    let fee = sdk::private::InboxFee {
        inbox: fee_inbox(),
        amount: INBOX_FEE,
    };
    let plans = plan_deshield(&b.d, &state, fee, fee).expect("the deshields plan");
    settle(
        &mut b.w.chain,
        &mut b.wallet,
        &b.keys,
        &plans.stable,
        None,
        Charge::Exempt,
    )
    .unwrap_or_else(|err| panic!("the stablecoin receipt's deshield: {err} | {err:?}"));
    assert_eq!(b.w.stable_balance(start.one_time.account), stable.amount);
    assert_eq!(b.private_token(stable.holding, b.d.stable_def), 0);
}

/// A deshield of the whole reshielded holding of `receipt` to `to`'s public holding, in the
/// shape the SDK's stablecoin deshield has: rooted at `P`'s token actor presented as the
/// receipt's owner alias, the holding and `P`'s native balance presented blinded, the fee paid
/// into the inbox inside the proof.
fn deshield_receipt(b: &Bench, receipt: &Receipt, to: AccountId) -> PrivatePlan {
    let (p, token) = (b.p(), b.d.token);
    let to_holding = b.d.holding_of(to, receipt.definition);
    let message = TokenMsg::TransferHeld {
        definition: receipt.definition,
        from_holding: receipt.holding,
        to,
        to_holding: to_holding.account_id,
        amount: receipt.amount,
    };
    PrivatePlan {
        asset: receipt.asset,
        root: Actor::new(p, token),
        message: borsh::to_vec(&message).expect("a token message encodes"),
        public: vec![to_holding, Actor::native_balance(fee_inbox())],
        signer_marks: Vec::new(),
        signers: Vec::new(),
        evidence: Vec::new(),
        admitted: Some(vec![fee_inbox()]),
        private: vec![
            PrivateAccount::Regular {
                account: p,
                signer_programs: vec![token],
                openings: Vec::new(),
            },
            PrivateAccount::Holding {
                address: receipt.holding,
                holder: p,
                binding: (token, holding_seed(receipt.owner, receipt.definition)),
                openings: Vec::new(),
            },
        ],
        presented: vec![
            (
                Actor::new(p, token),
                SenderPresentation::Blinded(receipt.owner_alias),
            ),
            (
                Actor::native_balance(p),
                SenderPresentation::Blinded(fresh()),
            ),
            (
                Actor::new(receipt.holding, token),
                SenderPresentation::Blinded(fresh()),
            ),
        ],
        promoted: Vec::new(),
        fee: PrivateFee::InProof {
            payer: p,
            recipient: fee_inbox(),
            amount: INBOX_FEE,
        },
    }
}
