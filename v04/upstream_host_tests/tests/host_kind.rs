//! Plan 16 step 5, task 6: the engine's reads when its host is upstream's stablecoin. `Init`
//! reads the real stablecoin and the standard price read; `SetCollateral` and `ObserveFeed`
//! observe through them: the pair in either order, the price's age, the oracle the stablecoin
//! names (D2), the projected redemption price, and the parameters this kind cannot honour (D5).

use auction_engine_params::{EngineError, args::CollateralArgs};
use engine_core::{
    check::{Refusal, fail_text},
    host::HostKind,
    msg::EngineMsg,
};
use harness::expect_revert;
use lee::Actor;
use risk_core::RiskArgs;
use stablecoin_core::Message;
use upstream_host_tests::{Q64, RAY, Sent, Setup, T0, UpstreamWorld};

const DAY_MS: u64 = 86_400_000;

fn refused(result: Sent, err: impl Into<Refusal>) {
    expect_revert(result, &fail_text(err));
}

/// `Init` with one field changed.
fn init_with(w: &mut UpstreamWorld, change: impl FnOnce(&mut EngineMsg)) -> Sent {
    let mut msg = w.init_msg();
    change(&mut msg);
    w.send_init(&msg)
}

/// `SetCollateral` with the world's defaults.
fn configure(w: &mut UpstreamWorld) -> Sent {
    w.set_collateral(UpstreamWorld::collateral_args(), RiskArgs::legacy())
}

/// Whether the last observation found the feed invalid.
fn feed_paused(w: &UpstreamWorld) -> bool {
    w.collateral_state().paused_since_ms.is_some()
}

#[test]
fn init_against_the_real_stablecoin_creates_a_config_of_the_upstream_kind() {
    let mut w = UpstreamWorld::bare();
    w.init().expect("Init reads the stablecoin and the price");
    let config = w.config_state().expect("the config exists");
    assert_eq!(config.host_kind, HostKind::UpstreamStablecoin);
    assert_eq!(config.host, w.stable.engine());
    assert_eq!(config.oracle, w.oracle);
    assert_eq!(config.stablecoin_definition_id, w.stable.definition());
    assert!(!config.pending_host_read, "the host read completed");
    assert_eq!(config.pending_read, None, "the price read completed");
}

#[test]
fn init_naming_another_stablecoin_definition_is_refused() {
    let mut w = UpstreamWorld::bare();
    let other = w.collateral_def;
    let result = init_with(&mut w, |msg| {
        if let EngineMsg::Init { stable_def, .. } = msg {
            *stable_def = other;
        }
    });
    refused(result, EngineError::HostMismatch);
    assert_eq!(w.config_state(), None);
}

#[test]
fn init_naming_another_token_program_is_refused() {
    let mut w = UpstreamWorld::bare();
    let other = w.relay;
    let result = init_with(&mut w, |msg| {
        if let EngineMsg::Init { token, .. } = msg {
            *token = other;
        }
    });
    refused(result, EngineError::HostMismatch);
    assert_eq!(w.config_state(), None);
}

/// The oracle `Init` names answers with a price, but it is not the one the stablecoin judges
/// health by (ADR-028).
#[test]
fn init_naming_another_oracle_is_refused() {
    let mut w = UpstreamWorld::bare();
    let quote = w.quote(Q64);
    let other = w.second_source("oracle-2", quote);
    let result = init_with(&mut w, |msg| {
        if let EngineMsg::Init { oracle, .. } = msg {
            *oracle = other;
        }
    });
    refused(result, EngineError::OracleMismatch);
    assert_eq!(w.config_state(), None);
}

/// The stablecoin reads the chain's one clock actor; the engine's bounds on what the stablecoin
/// will see at a seizure hold only if the config reads the same clock, so `Init` of this kind
/// refuses any other.
#[test]
fn init_naming_another_clock_is_refused() {
    let mut w = UpstreamWorld::bare();
    let chain = w.chain.clock();
    for other in [
        Actor::new(chain.account_id, w.relay),
        Actor::new(w.admin, chain.program_account_id),
    ] {
        let result = init_with(&mut w, |msg| {
            if let EngineMsg::Init { clock, .. } = msg {
                *clock = other;
            }
        });
        refused(result, EngineError::WrongAccount("clock"));
        assert_eq!(w.config_state(), None);
    }
    w.init().expect("with the chain's clock it is accepted");
}

/// The stablecoin does not answer the mock host's messages: a config of the mock kind cannot be
/// created against it.
#[test]
fn init_naming_the_mock_kind_against_the_stablecoin_is_refused() {
    let mut w = UpstreamWorld::bare();
    w.host_kind = HostKind::Mock;
    assert!(w.init().is_err());
    assert_eq!(w.config_state(), None);
}

/// An actor that is not an engine state (a position) is not a host.
#[test]
fn init_naming_a_position_as_the_host_is_refused() {
    let mut w = UpstreamWorld::bare();
    let owner = w.open_position("owner", 300_000, 100_000);
    let position = w.stable.at(owner.account);
    let result = init_with(&mut w, |msg| {
        if let EngineMsg::Init { host, .. } = msg {
            *host = position;
        }
    });
    refused(result, EngineError::HostMismatch);
}

#[test]
fn set_collateral_observes_through_the_stablecoin_and_the_price_read() {
    let mut w = UpstreamWorld::bare();
    w.init().expect("Init");
    configure(&mut w).expect("SetCollateral observes");
    let coll = w.collateral_state();
    assert_eq!(coll.ctx.host_kind, HostKind::UpstreamStablecoin);
    assert_eq!(coll.pending, None, "the observation completed");
    assert!(!feed_paused(&w), "a price at the redemption price is valid");
    assert_eq!(coll.last_seen_oracle_ts, Some(T0));
}

/// With the redemption price at 4 the sanity window is `[2, 8]` collateral per coin. The pair
/// `(stablecoin, collateral)` at 4 is 4; the pair `(collateral, stablecoin)` at 1/4 is 4 too;
/// the same pair at 4 is 1/4, outside the window: the quote is inverted, not taken as it is.
#[test]
fn a_price_reads_the_same_in_either_pair_order() {
    let mut w = UpstreamWorld::bare_with(Setup {
        redemption_ray: 4 * RAY,
        ..Setup::default()
    });
    w.init().expect("Init");
    configure(&mut w).expect("SetCollateral");
    assert!(!feed_paused(&w), "direct, 4");

    let inverse = |w: &UpstreamWorld, price| twap_oracle_core::OraclePrice {
        base_asset: w.collateral_def,
        quote_asset: w.stable.definition(),
        ..w.quote(price)
    };
    let quarter = inverse(&w, Q64 / 4);
    w.publish(quarter);
    w.observe_feed().expect("ObserveFeed");
    assert!(!feed_paused(&w), "inverse, 1/4 is 4");

    let four = inverse(&w, 4 * Q64);
    w.publish(four);
    w.observe_feed()
        .expect("ObserveFeed records an invalid feed");
    assert!(feed_paused(&w), "inverse, 4 is 1/4: outside the window");

    w.publish_ray(4 * RAY);
    w.observe_feed().expect("ObserveFeed");
    assert!(!feed_paused(&w), "direct, 4 again");
}

#[test]
fn a_price_of_another_pair_is_an_oracle_mismatch() {
    let mut w = UpstreamWorld::bare();
    w.init().expect("Init");
    configure(&mut w).expect("SetCollateral");
    let (_, stranger) = w.signer("another-asset");
    for (base, quote) in [
        (w.stable.definition(), stranger),
        (stranger, w.collateral_def),
        (w.collateral_def, w.collateral_def),
    ] {
        let price = twap_oracle_core::OraclePrice {
            base_asset: base,
            quote_asset: quote,
            ..w.quote(Q64)
        };
        w.publish(price);
        refused(w.observe_feed(), EngineError::OracleMismatch);
    }
}

#[test]
fn a_reply_that_is_not_a_price_is_an_oracle_mismatch() {
    let mut w = UpstreamWorld::bare();
    w.init().expect("Init");
    configure(&mut w).expect("SetCollateral");
    let good = borsh::to_vec(&twap_oracle_core::PriceReply {
        price: w.quote(Q64),
    })
    .expect("encodes");
    let short = good.get(..135).expect("136 bytes");
    let long = [good.as_slice(), &[0]].concat();
    for bad in [short, long.as_slice(), &[]] {
        w.publish_bytes(bad);
        refused(w.observe_feed(), EngineError::OracleMismatch);
    }
}

#[test]
fn a_price_source_that_never_answers_fails_the_observation() {
    let mut w = UpstreamWorld::bare();
    w.init().expect("Init");
    configure(&mut w).expect("SetCollateral");
    w.silence();
    refused(w.observe_feed(), EngineError::OracleMismatch);
}

/// The price source has another actor send a perfectly good price to the collateral actor: it
/// is not the actor that was asked, so the reply is not taken and the transaction is refused.
#[test]
fn a_price_from_an_actor_that_was_not_asked_is_refused() {
    let mut w = UpstreamWorld::bare();
    w.init().expect("Init");
    configure(&mut w).expect("SetCollateral");
    let quote = w.quote(Q64);
    let via = w.second_source("oracle-2", quote.clone());
    let reply = borsh::to_vec(&twap_oracle_core::PriceReply { price: quote }).expect("encodes");
    w.publish_via(via, &reply);
    let root = w.collateral;
    let msg = EngineMsg::ObserveFeed {
        config: w.config.account_id,
        collateral_def: w.collateral_def,
        now_ms: w.now_ms,
    };
    let actors = [root, w.stable.engine(), w.oracle, w.chain.clock(), via];
    assert!(w.chain.send(root, &actors, &[], &msg).is_err());
    assert_eq!(w.collateral_state().pending, None);
}

/// A price older than the type's max age is observed as an invalid feed (a liquidation on it is
/// `PriceFeedStale`, task 7), and a fresh one clears it.
#[test]
fn a_price_older_than_the_max_age_is_an_invalid_feed() {
    let mut w = UpstreamWorld::bare();
    w.init().expect("Init");
    configure(&mut w).expect("SetCollateral");
    let max_age = UpstreamWorld::collateral_args().max_oracle_age_ms;
    w.set_now_ms(T0 + max_age + 1);
    w.observe_feed().expect("ObserveFeed records a stale feed");
    assert!(feed_paused(&w));
    w.publish_ray(RAY);
    w.observe_feed().expect("ObserveFeed");
    assert!(!feed_paused(&w));
}

/// D2: the stablecoin's admin points the stablecoin at another oracle. The engine keeps the one
/// named at `Init` and refuses to observe while the two differ; pointing back restores it.
#[test]
fn an_oracle_changed_by_the_stablecoin_s_admin_stops_observations() {
    let mut w = UpstreamWorld::bare();
    w.init().expect("Init");
    configure(&mut w).expect("SetCollateral");
    let quote = w.quote(Q64);
    let other = w.second_source("oracle-2", quote);
    let stable = w.stable.clone();
    let point_at = |oracle: Actor| Message::SetMarketPriceOracle {
        oracle_account_id: oracle.account_id,
        oracle_program_id: oracle.program_account_id,
    };
    w.stable_admin(&stable, &point_at(other))
        .expect("the admin changes the oracle");
    refused(w.observe_feed(), EngineError::OracleMismatch);
    let ours = w.oracle;
    w.stable_admin(&stable, &point_at(ours))
        .expect("the admin points back");
    w.observe_feed().expect("ObserveFeed");
}

/// A world whose redemption rate the controller drove to its clamp above one (the market at half
/// the redemption price), a day later, the engine initialised. With `rate_moves` false the
/// controller's gain is zero and the rate stays one.
fn a_day_after_the_rate_update(rate_moves: bool) -> UpstreamWorld {
    let gain = if rate_moves { RAY } else { 0 };
    let mut w = UpstreamWorld::bare_with(Setup {
        proportional_gain: i128::try_from(gain).expect("fits"),
        ..Setup::default()
    });
    w.set_now_ms(T0 + 1_000);
    w.publish_ray(RAY / 2);
    w.update_redemption_rate()
        .expect("the redemption rate is updated");
    w.set_now_ms(T0 + 1_000 + DAY_MS);
    w.publish_ray(RAY);
    w.init().expect("Init");
    w
}

/// The redemption price the engine uses is the one projected to the claim, not the stored one:
/// a day at the top rate moves it by about 0.086 %, and a price 0.05 % above twice the stored
/// redemption price is inside the sanity window only after projection.
#[test]
fn the_sanity_window_moves_with_the_projected_redemption_price() {
    let just_above = 2 * RAY + RAY / 1_000;
    let mut still = a_day_after_the_rate_update(false);
    assert_eq!(
        still
            .stable_engine()
            .redemption
            .redemption_rate_per_millisecond,
        RAY
    );
    still.publish_ray(just_above);
    configure(&mut still).expect("SetCollateral");
    assert!(feed_paused(&still), "outside twice the stored price");

    let mut moving = a_day_after_the_rate_update(true);
    let redemption = moving.stable_engine().redemption;
    assert_eq!(redemption.redemption_price_at_last_update, RAY);
    assert!(redemption.redemption_rate_per_millisecond > RAY);
    moving.publish_ray(just_above);
    configure(&mut moving).expect("SetCollateral");
    assert!(!feed_paused(&moving), "inside twice the projected price");
}

/// D5: this kind has no ring and no breaker (the price is already a TWAP, and there is no
/// second source to compare it with), and its reading is already RAY. `SetCollateral` refuses a
/// type that claims otherwise.
#[test]
fn set_collateral_refuses_what_this_kind_cannot_honour() {
    let mut w = UpstreamWorld::bare();
    w.init().expect("Init");
    // The Tier 2 type of the mock worlds: valid there with the recommended preset.
    let tier2 = CollateralArgs {
        max_oracle_age_ms: 600_000,
        band_hi_bps: 15_000,
        ..UpstreamWorld::collateral_args()
    };
    let twap = RiskArgs::recommended();
    assert!(twap.twap_window_ms > 0, "the preset turns the ring on");
    refused(w.set_collateral(tier2, twap), EngineError::InvalidConfig);
    let q64 = CollateralArgs {
        oracle_scale: 1,
        ..UpstreamWorld::collateral_args()
    };
    refused(
        w.set_collateral(q64, RiskArgs::legacy()),
        EngineError::InvalidConfig,
    );
    assert_eq!(w.chain.raw_state(w.collateral), None, "no type was created");
    configure(&mut w).expect("the same type with them off");
}
