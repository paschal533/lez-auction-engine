//! Decision D7 with upstream's own oracle: the protocol token's reference price read from the
//! real TWAP program through the standard price read. The other cases (a wrong pair, a stale
//! price, no reply and so on) use the probe, in `v04/harness/tests/ref_standard.rs`.
//!
//! The price here is the one the oracle's window opens with. Its averaging over many ticks and
//! its publishing path are not exercised.

use auction_engine_params::args::EngineParamsArgs;
use engine_core::{
    actors::{protocol_def, surplus_actor, surplus_vault_holding},
    msg::EngineMsg,
    system_state::SurplusAuctionState,
};
use lee::Actor;
use risk_core::{EngineExtArgs, REF_SCALE_STANDARD};
use twap_oracle_core::{
    Message as OracleMessage, compute_oracle_price_account_pda, compute_price_observations_pda,
};
use upstream_host_tests::{Q64, RAY, UpstreamWorld};

/// The oracle's averaging window, ms.
const WINDOW_MS: u64 = 2_048_000;

#[test]
fn a_surplus_auction_is_priced_by_the_real_twap_oracle() {
    let mut w = UpstreamWorld::bare();
    let config = w.config.account_id;
    let (token, coin) = (protocol_def(w.engine, config), w.stable.definition());

    // The oracle quotes 2.25 coins per protocol token; the admin's price is 2.
    let twap = w.chain.program("twap_oracle");
    let (source_key, source) = w.signer("price-source");
    let tick = Actor::new(source, twap);
    let create = OracleMessage::CreateCurrentTickAccount {
        initial_price: Q64 * 9 / 4,
    };
    w.chain
        .send(tick, &[tick], &[&source_key], &create)
        .expect("the current-tick actor is created");
    let price = Actor::new(
        compute_oracle_price_account_pda(twap, source, WINDOW_MS),
        twap,
    );
    let observations = Actor::new(
        compute_price_observations_pda(twap, source, WINDOW_MS),
        twap,
    );
    let open = OracleMessage::CreatePriceAccounts {
        window_duration: WINDOW_MS,
        base_asset: token,
        quote_asset: coin,
    };
    let actors = [tick, w.chain.clock(), observations, price];
    w.chain
        .send(tick, &actors, &[&source_key], &open)
        .expect("the window opens");

    let params = EngineParamsArgs {
        protocol_token_enabled: true,
        ref_oracle_enabled: true,
        ..UpstreamWorld::engine_params()
    };
    assert_eq!(params.protocol_token_ref_price, 2 * RAY);
    let need = params.surplus_buffer_target + params.surplus_lot;
    let mut init = w.init_msg_with(params);
    if let EngineMsg::Init {
        ref_oracle, ext, ..
    } = &mut init
    {
        *ref_oracle = Some(price);
        **ext = EngineExtArgs {
            ref_scale: REF_SCALE_STANDARD,
            ..EngineExtArgs::legacy()
        };
    }
    w.send_init(&init).expect("the engine is initialised");

    let owner = w.open_position("owner", 10 * need, 2 * need);
    let buffer = w.buffer();
    w.transfer(&owner.coins_key, buffer.account_id, need)
        .expect("the buffer is funded");

    let start = EngineMsg::StartSurplus {
        config,
        nonce: 0,
        now_ms: w.now_ms,
    };
    let auction = surplus_actor(w.engine, config, 0);
    let actors = [
        w.config,
        w.accounting,
        buffer,
        w.at_token(coin),
        w.chain.clock(),
        price,
        auction,
        surplus_vault_holding(w.engine, w.token, auction.account_id),
    ];
    w.chain
        .send(w.config, &actors, &[], &start)
        .expect("the surplus auction starts");
    let state = w.chain.raw_state(auction).expect("the auction exists");
    let state = SurplusAuctionState::decode(&state).expect("an auction");
    // The oracle rounds to ticks of 0.01 %.
    let expected = 9 * RAY / 4;
    assert!(state.ref_ray.abs_diff(expected) <= expected / 10_000);
}
