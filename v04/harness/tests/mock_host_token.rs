//! The mock host on upstream's token (ADR-089, Plan 16 step 3, A4): the host initialises a
//! position's vault before it is paid, mints the stablecoin through a mint authority only its own
//! params actor can use, and a seizure moves exactly the position's collateral.

use harness::expect_revert;
use lee::Actor;
use mock_host_core::{HostMsg, mint_authority_id, position_id, vault_id};
use oracle_core::OracleMsg;
use upstream_token_core::{Message, TokenHolding};

#[path = "support/host_world.rs"]
mod host_world;
use host_world::{COLLATERAL, DEBT, MIN_CR_RAY, RAY, UNSAFE_PRICE, World, forward};

const JUNK_SUPPLY: u128 = 1_000_000;

/// A second collateral-shaped token `name`, its whole supply in the account of the signer
/// `holder`. Returns the definition actor and the holder's token actor.
fn junk_token(w: &mut World, name: &str, holder: &str) -> (Actor, Actor) {
    let (def_key, def_account) = w.chain.key(name);
    let (holder_key, holder_account) = w.chain.key(holder);
    w.chain.fund(def_account, 1);
    w.chain.fund(holder_account, 1);
    let definition = Actor::new(def_account, w.token);
    let holding = Actor::new(holder_account, w.token);
    w.chain
        .send(
            definition,
            &[definition, holding],
            &[&def_key, &holder_key],
            &Message::NewDefinition {
                name: name.to_owned(),
                total_supply: JUNK_SUPPLY,
                mint_authority: None,
                holding: holder_account,
            },
        )
        .expect("the junk token is created");
    (definition, holding)
}

#[test]
fn open_position_initialises_the_vault_as_a_collateral_holding() {
    let mut w = World::new(true);
    let (owner, cdef) = (w.owner, w.collateral_def);
    assert_eq!(
        w.holding_state(w.vault),
        None,
        "no vault before the position"
    );

    w.open(owner, COLLATERAL, true).expect("the position opens");

    assert_eq!(
        w.holding_state(w.vault),
        Some(TokenHolding {
            definition_id: cdef.account_id,
            balance: COLLATERAL,
        })
    );
}

/// The vault is initialised for the host's collateral before the deposit, so the token refuses a
/// deposit of anything else: a position cannot be backed by another token.
#[test]
fn a_deposit_from_a_holding_of_another_token_is_refused() {
    let mut w = World::new(true);
    let (junk_def, junk_holding) = junk_token(&mut w, "junk", "junk-owner");
    let (key, owner) = w.chain.key("junk-owner");
    let proxy = Actor::new(owner, w.host);
    let position = Actor::new(position_id(w.host, owner), w.host);
    let vault = Actor::new(vault_id(w.host, owner), w.token);
    let msg = w.proxied(HostMsg::OpenPosition {
        owner,
        collateral: COLLATERAL,
    });
    let actors = [
        proxy,
        w.params,
        position,
        junk_holding,
        vault,
        w.collateral_def,
        junk_def,
    ];

    expect_revert(
        w.chain.send(proxy, &actors, &[&key], &msg),
        "recipient holds another token",
    );

    assert_eq!(w.chain.raw_state(position), None, "no position");
    assert_eq!(w.holding_state(vault), None, "no vault");
    assert_eq!(w.balance(junk_holding, junk_def), JUNK_SUPPLY);
}

#[test]
fn generate_debt_mints_through_the_hosts_mint_authority() {
    let mut w = World::new(true);
    let (owner, sdef) = (w.owner, w.stable_def);
    let authority = w.mint_authority(w.params);
    w.open(owner, COLLATERAL, true).expect("the position opens");

    w.generate_debt(DEBT).expect("debt is generated");

    assert_eq!(w.supply(sdef), DEBT);
    assert_eq!(w.balance(w.owner_stable, sdef), DEBT);
    assert_eq!(
        w.chain.raw_state(authority),
        None,
        "the authority's token actor keeps no state"
    );

    // Nobody but the host can speak as the authority: a root `Mint` there carries no grant.
    let mint = Message::Mint {
        definition: sdef.account_id,
        to: w.owner_stable.account_id,
        amount: 1,
    };
    let actors = [authority, sdef, w.owner_stable];
    expect_revert(
        w.chain
            .send(authority, &actors, &[&w.owner_key.clone()], &mint),
        "mint authority must authorize",
    );
    assert_eq!(w.supply(sdef), DEBT);
}

/// ADR-090 on the host side: a whole seizure pays custody exactly the position's collateral. What
/// somebody donated to the host vault stays there.
#[test]
fn a_whole_seizure_moves_the_positions_collateral_and_leaves_a_donation() {
    const DONATION: u128 = 7;
    let mut w = World::with_position(true);
    let (cdef, owner_holding, vault) = (w.collateral_def, w.owner_holding, w.vault);
    let donate = Message::Transfer {
        to: vault.account_id,
        amount: DONATION,
    };
    w.chain
        .send(
            owner_holding,
            &[owner_holding, vault],
            &[&w.owner_key.clone()],
            &donate,
        )
        .expect("the vault takes a donation");
    w.set_price(UNSAFE_PRICE);
    let engine = w.engine;

    w.liquidate(engine).expect("the position is liquidated");

    assert_eq!(w.balance(w.custody, cdef), COLLATERAL);
    assert_eq!(w.balance(vault, cdef), DONATION);
    assert_eq!(w.position_state(), Some(w.expected_position(0, 0)));
}

/// Security review of Plan 16 step 3 (HIGH): anyone may initialise a params actor of their own
/// under the host program. One that names the real stablecoin, with a worthless collateral token
/// of the attacker's, must not be able to mint it: the mint authority is per params actor, and
/// the stablecoin's definition names the real host's.
#[test]
fn a_second_params_actor_cannot_mint_the_real_stablecoin() {
    let mut w = World::with_position(true);
    let sdef = w.stable_def;
    let (junk_def, junk_holding) = junk_token(&mut w, "junk", "attacker");
    let (key, attacker) = w.chain.key("attacker");
    let loot = w.new_holding("attacker-stable", sdef);

    // The attacker's own params actor: the real token and stablecoin, its own collateral and
    // an oracle it publishes itself.
    let (params_key, params_account) = w.chain.key("rogue-params");
    let (oracle_key, oracle_account) = w.chain.key("rogue-oracle");
    let (_, publisher_account) = w.chain.key("rogue-publisher");
    w.chain.fund(params_account, 1);
    w.chain.fund(publisher_account, 1);
    let rogue = Actor::new(params_account, w.host);
    let oracle = Actor::new(oracle_account, w.chain.program("oracle"));
    let publisher = Actor::new(publisher_account, w.chain.program("relay"));
    w.chain
        .send(
            oracle,
            &[oracle],
            &[&oracle_key],
            &OracleMsg::Init { publisher },
        )
        .expect("the rogue oracle is initialised");
    let publish = OracleMsg::Publish {
        price_ray: RAY / 2,
        timestamp_ms: 1,
        confidence: 0,
    };
    w.chain
        .send(
            publisher,
            &[publisher, oracle],
            &[],
            &forward(oracle, &publish),
        )
        .expect("the rogue publisher publishes");
    let init = HostMsg::Init {
        admin: rogue,
        token: w.token,
        stable_def: sdef.account_id,
        collateral_def: junk_def.account_id,
        oracle,
        redemption_price_ray: RAY,
        min_cr_ray: MIN_CR_RAY,
    };
    w.chain
        .send(rogue, &[rogue], &[&params_key], &init)
        .expect("anyone may initialise a params actor of their own");

    // A position under it, backed by the junk token.
    let proxy = Actor::new(attacker, w.host);
    let position = Actor::new(position_id(w.host, attacker), w.host);
    let vault = Actor::new(vault_id(w.host, attacker), w.token);
    let proxied = |message| HostMsg::Proxy {
        params: params_account,
        message: Box::new(message),
    };
    let open = proxied(HostMsg::OpenPosition {
        owner: attacker,
        collateral: COLLATERAL,
    });
    w.chain
        .send(
            proxy,
            &[proxy, rogue, position, junk_holding, vault, junk_def],
            &[&key],
            &open,
        )
        .expect("the rogue position opens on junk collateral");

    let generate = proxied(HostMsg::GenerateDebt {
        normalized_debt: DEBT,
        to: loot.account_id,
    });
    let actors = [
        proxy,
        rogue,
        position,
        w.mint_authority(rogue),
        w.mint_authority(w.params),
        sdef,
        loot,
    ];
    let result = w.chain.send(proxy, &actors, &[&key], &generate);

    expect_revert(result, "sender is not the mint authority");
    assert_eq!(w.supply(sdef), DEBT, "only the real position's debt exists");
    assert_eq!(w.balance(loot, sdef), 0);
    assert_ne!(
        w.mint_authority(rogue),
        w.mint_authority(w.params),
        "each params actor has its own authority"
    );
    assert_eq!(
        w.mint_authority(w.params).account_id,
        mint_authority_id(w.host, w.params.account_id)
    );
}
