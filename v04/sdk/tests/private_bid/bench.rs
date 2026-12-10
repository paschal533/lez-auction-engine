//! The bench: the engine world with a position liquidated as auction 0 at price 0.5 (the numbers
//! of `harness/tests/bid.rs`), a holder whose known public account shielded its stablecoin and
//! native money into its key set's private account, the fee inbox, and a public rival bidder.

use harness::{Chain, Key, World, bidding::Bidder, private::fee_inbox, world::RAY};
use lee::{AccountId, Actor, native_token, test_utils::TestPrivateKeys};
use lee_core::AuthorizationSecretKey;
use sdk::{
    Deployment, StateSource,
    private::{Asset, Held, PrivateAccount, PrivateFee, PrivateKeys, PrivatePlan},
};
use token_core::{Holding, TokenMsg, holding_seed};

use crate::prover::{Charge, Wallet, settle};

/// The liquidated position: 500,000 collateral, 600,000 debt, price 0.5; lot 499,975.
pub const COLLATERAL: u128 = 500_000;
pub const DEBT: u128 = 600_000;
/// What a bid needs to settle the auction at once.
pub const TARGET: u128 = 660_000;
/// The chain time of the liquidation, ms.
pub const T: u64 = 1_000_000;
/// What the holder shields of the stablecoin, and of the native token.
pub const SHIELDED: u128 = 300_000;
pub const SHIELDED_NATIVE: u128 = 100_000;
/// What the rival holds.
pub const RIVAL_FUNDS: u128 = 1_000_000;

/// A key set of `lee`'s test shape; `tag` picks it.
pub fn key_set(tag: u8) -> (TestPrivateKeys, PrivateKeys) {
    let keys = TestPrivateKeys {
        ask: AuthorizationSecretKey([tag; 32]),
        d: [tag.wrapping_add(1); 32],
        z: [tag.wrapping_add(2); 32],
    };
    let public = PrivateKeys {
        npk: keys.npk(),
        vpk: keys.vpk(),
    };
    (keys, public)
}

/// The harness chain as the SDK's state source.
struct InProcess<'c>(&'c Chain);

impl StateSource for InProcess<'_> {
    fn actor_state(&self, actor: Actor) -> Option<Vec<u8>> {
        self.0.raw_state(actor)
    }

    fn account_exists(&self, account: AccountId) -> bool {
        self.0.account_exists(account)
    }
}

pub struct Bench {
    pub w: World,
    pub d: Deployment,
    pub position: AccountId,
    /// The bidder's key set: the secrets the prover holds, and the public halves the SDK takes.
    pub keys: TestPrivateKeys,
    pub public: PrivateKeys,
    /// The holder's known public account, which shielded the funds.
    pub holder: Key,
    pub wallet: Wallet,
    pub rival: Bidder,
}

impl Bench {
    /// The world, the position liquidated, the holder's funds shielded.
    pub fn new() -> Self {
        let mut w = World::new_at(RAY / 2);
        w.set_now_ms(T);
        let position = w.open_unsafe_position(COLLATERAL, DEBT);
        w.set_price(RAY / 2);
        w.liquidate(position, 0).expect("the keeper liquidates");
        let holder = w.fund_bidder("holder", SHIELDED);
        let rival = w.fund_bidder("rival", RIVAL_FUNDS);
        w.chain.fund(fee_inbox(), 0);
        let (source_key, source) = w.chain.key("native-source");
        w.chain.fund(source, SHIELDED_NATIVE);
        let (from, to) = (
            Actor::native_balance(source),
            Actor::native_balance(holder.account),
        );
        let transfer = native_token::Message::Transfer {
            to: holder.account,
            amount: SHIELDED_NATIVE,
        };
        w.chain
            .send(from, &[from, to], &[&source_key], &transfer)
            .expect("the holder gets native money");
        let d = Deployment::load(&InProcess(&w.chain), w.engine, w.config.account_id)
            .expect("the config loads");
        let (keys, public) = key_set(61);
        let mut bench = Self {
            w,
            d,
            position,
            keys,
            public,
            holder: holder.key,
            wallet: Wallet::default(),
            rival,
        };
        bench.shield();
        harness::invariants::check(&bench.w);
        bench
    }

    /// The bidder's private account `P`.
    pub fn p(&self) -> AccountId {
        self.public.account()
    }

    /// The holding the holder shielded the stablecoin into, recorded to `P`.
    pub fn h(&self) -> AccountId {
        self.public
            .holding(self.d.token, self.p(), self.d.stable_def)
    }

    /// The holder's public account moves `SHIELDED_NATIVE` of the native token to `P` and
    /// `SHIELDED` of the stablecoin to `P`'s holding `H` (fee-exempt, as the harness's setup is).
    fn shield(&mut self) {
        let holder = self.holder.account();
        let p = self.p();
        let native = Actor::native_balance(holder);
        let native_shield = PrivatePlan {
            asset: Asset::Native,
            root: native,
            message: borsh::to_vec(&native_token::Message::Transfer {
                to: p,
                amount: SHIELDED_NATIVE,
            })
            .expect("a native transfer encodes"),
            public: vec![native],
            signer_marks: vec![native],
            signers: vec![holder],
            evidence: Vec::new(),
            admitted: None,
            private: vec![PrivateAccount::Regular {
                account: p,
                signer_programs: Vec::new(),
                openings: Vec::new(),
            }],
            presented: Vec::new(),
            promoted: vec![Actor::native_balance(p)],
            fee: PrivateFee::Declared { payer: holder },
        };
        let key = self.holder.clone();
        settle(
            &mut self.w.chain,
            &mut self.wallet,
            &self.keys,
            &native_shield,
            Some(&key),
            Charge::Exempt,
        )
        .expect("the native shield settles");

        let (token, sdef, h) = (self.d.token, self.d.stable_def, self.h());
        let proxy = Actor::new(holder, token);
        let from = self.d.holding_of(holder, sdef);
        let token_shield = PrivatePlan {
            asset: Asset::Stable,
            root: proxy,
            message: borsh::to_vec(&TokenMsg::TransferHeld {
                definition: sdef,
                from_holding: from.account_id,
                to: p,
                to_holding: h,
                amount: SHIELDED,
            })
            .expect("a token message encodes"),
            public: vec![proxy, from],
            signer_marks: vec![proxy],
            signers: vec![holder],
            evidence: Vec::new(),
            admitted: None,
            private: vec![PrivateAccount::Holding {
                address: h,
                holder: p,
                binding: (token, holding_seed(p, sdef)),
                openings: Vec::new(),
            }],
            presented: Vec::new(),
            promoted: Vec::new(),
            fee: PrivateFee::Declared { payer: holder },
        };
        settle(
            &mut self.w.chain,
            &mut self.wallet,
            &self.keys,
            &token_shield,
            Some(&key),
            Charge::Exempt,
        )
        .expect("the stablecoin shield settles");
        assert_eq!(self.w.stable_balance(holder), 0);
        assert_eq!(self.private_native(), SHIELDED_NATIVE);
        assert_eq!(self.private_token(h, sdef), SHIELDED);
    }

    /// What `account` holds publicly.
    pub fn held(&self, account: AccountId) -> Held {
        Held {
            stable: self.w.stable_balance(account),
            collateral: self.w.collateral_balance(account),
            native: self.w.chain.native_balance(account),
        }
    }

    /// `P`'s private native balance, as the wallet last saw it.
    pub fn private_native(&self) -> u128 {
        self.wallet
            .account(self.p())
            .expect("the wallet knows P")
            .data
            .native_balance()
            .expect("a native balance")
    }

    /// The balance of the private holding at `address`, as the wallet last saw it, checked to be
    /// of `definition`.
    pub fn private_token(&self, address: AccountId, definition: AccountId) -> u128 {
        let account = self
            .wallet
            .account(address)
            .unwrap_or_else(|| panic!("the wallet knows no holding {address}"));
        let holding = holding_of(account, self.d.token);
        assert_eq!(holding.definition, definition, "the holding's definition");
        holding.balance
    }
}

/// The token state of a private holding's account.
pub fn holding_of(account: &lee::Account, token: AccountId) -> Holding {
    let state = account
        .data
        .actor_states
        .get(&token)
        .expect("the holding has a token state");
    Holding::decode(state.as_ref()).expect("a holding")
}
