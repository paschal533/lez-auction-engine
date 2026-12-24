//! The bench: the engine world with a position liquidated as auction 0 at price 0.5 (the numbers
//! of `harness/tests/bid.rs`), a bidder with two key sets (`P` holding stablecoin and native
//! money that a known public holder shielded into it, `Q` empty), the fee inbox, and a public
//! rival bidder.

use harness::{
    Chain, Key, World,
    bidding::Bidder,
    private::fee_inbox,
    private_wallet::{Call, PrivateWallet, Role, key_set},
    world::RAY,
};
use lee::{AccountId, Actor, native_token, test_utils::TestPrivateKeys};
use sdk::{
    Deployment, StateSource,
    private::{FlowState, Held, PrivateKeys, payout},
};
use upstream_token_core::Message;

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

fn public_halves(keys: &TestPrivateKeys) -> PrivateKeys {
    PrivateKeys {
        npk: keys.npk(),
        vpk: keys.vpk(),
    }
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
    /// `P` and `Q` as the SDK takes them; the wallet holds their secrets.
    pub from: PrivateKeys,
    pub target: PrivateKeys,
    /// The holder's known public account, which shielded the funds.
    pub holder: Key,
    pub wallet: PrivateWallet,
    pub rival: Bidder,
}

impl Bench {
    /// The world, the position liquidated, the holder's funds shielded into `P`.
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
        let (p, q) = (key_set(61), key_set(71));
        let (from, target) = (public_halves(&p), public_halves(&q));
        let mut wallet = PrivateWallet::default();
        wallet.add(p);
        wallet.add(q);
        let mut bench = Self {
            w,
            d,
            position,
            from,
            target,
            holder: holder.key,
            wallet,
            rival,
        };
        bench.shield();
        harness::invariants::check(&bench.w);
        bench
    }

    pub fn p(&self) -> AccountId {
        self.from.account()
    }

    pub fn q(&self) -> AccountId {
        self.target.account()
    }

    /// `account` becomes a private holding of `definition` (fee-exempt setup).
    pub fn open_private(&mut self, account: AccountId, definition: AccountId) {
        let at = self.d.holding(account);
        let call = Call::new(at, &Message::InitializeHolding { definition })
            .public([self.d.holding(definition)])
            .private(account, Role::Spends)
            .blinded(at, crate::driver::fresh());
        self.wallet
            .send(&mut self.w.chain, &call, &[])
            .expect("a private holding opens");
    }

    /// The holder's native money and stablecoin to `P`, one transaction each (fee-exempt, as the
    /// harness's setup is).
    fn shield(&mut self) {
        let (holder, p) = (self.holder.clone(), self.p());
        let account = holder.account();
        self.open_private(p, self.d.stable_def);
        let native = Actor::native_balance(account);
        let transfer = native_token::Message::Transfer {
            to: p,
            amount: SHIELDED_NATIVE,
        };
        let call = Call::new(native, &transfer)
            .signed(native)
            .private(p, Role::IsPaid)
            .promote(Actor::native_balance(p));
        self.wallet
            .send(&mut self.w.chain, &call, &[&holder])
            .expect("the native shield settles");
        let at = self.d.holding(account);
        let transfer = Message::Transfer {
            to: p,
            amount: SHIELDED,
        };
        let call = Call::new(at, &transfer)
            .signed(at)
            .private(p, Role::IsPaid)
            .promote(self.d.holding(p));
        self.wallet
            .send(&mut self.w.chain, &call, &[&holder])
            .expect("the stablecoin shield settles");
        assert_eq!(self.w.stable_balance(account), 0);
        assert_eq!(self.wallet.native(p), SHIELDED_NATIVE);
        assert_eq!(self.private_token(p, self.d.stable_def), SHIELDED);
    }

    /// What the flow `state` has left to bring back: what `F` holds, and the bid's payout if it
    /// waits at the target's alias unclaimed.
    pub fn held(&self, state: &FlowState) -> Held {
        let f = state.one_time.account;
        Held {
            stable: self.w.balance(f, self.d.stable_def),
            collateral: self
                .wallet
                .unclaimed(&self.w.chain, self.q(), &state.payout_opening())
                .iter()
                .find_map(|waiting| payout(&self.d, state, &waiting.body))
                .unwrap_or(0),
            native: self.w.chain.native_balance(f),
        }
    }

    /// What the private `account` holds, checked to be of `definition`; 0 with no token state.
    pub fn private_token(&self, account: AccountId, definition: AccountId) -> u128 {
        self.wallet
            .holding(account, self.d.token)
            .map_or(0, |held| {
                assert_eq!(held.definition_id, definition, "the holding's definition");
                held.balance
            })
    }
}
