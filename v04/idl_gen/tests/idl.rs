//! The committed IDL is what SPEL generates from the sources, and it describes the bytes the
//! engine really reads: values made from the IDL alone decode as the engine's own types.

use auction_engine_params::args::{CollateralArgs, EngineParamsArgs};
use borsh::BorshDeserialize;
use engine_core::{
    msg::EngineMsg,
    state::{AccountingState, AuctionState, CollateralState, ConfigState, LiquidationRecordState},
    system_state::{DebtAuctionState, SurplusAuctionState},
};
use lee_core::account::AccountId;
use spel_framework_core::{
    decode::{decode_message, decode_named},
    idl::{IdlField, IdlType, SpelIdl},
};

fn committed() -> SpelIdl {
    let text = std::fs::read_to_string(idl_gen::committed_path()).expect("the committed IDL");
    SpelIdl::from_json(&text).expect("SPEL reads the committed IDL")
}

#[test]
fn the_committed_idl_matches_the_sources() {
    let generated = idl_gen::to_json(&idl_gen::generate(&idl_gen::v04_dir()).expect("generates"));
    let committed = std::fs::read_to_string(idl_gen::committed_path()).expect("the committed IDL");
    assert!(
        committed.replace('\r', "") == generated.expect("serialises"),
        "run `cargo run -p idl_gen` in v04 and commit idl/auction_engine-idl.json"
    );
}

/// README.md tells a client which messages are its own: the first five, and those whose text says
/// so.
#[test]
fn a_client_sends_twenty_one_of_the_messages() {
    let idl = committed();
    let roots: Vec<&str> = idl
        .messages
        .iter()
        .filter(|m| m.tag < 5 || m.docs.as_deref().is_some_and(|d| d.contains("Root at")))
        .map(|m| m.name.as_str())
        .collect();
    assert_eq!(
        roots,
        [
            "Init",
            "SetCollateral",
            "Liquidate",
            "Bid",
            "ClaimLeftover",
            "SettleEmpty",
            "SetEngineParams",
            "ObserveFeed",
            "SettleDebt",
            "StartSurplus",
            "TakeSurplus",
            "CloseSurplus",
            "StartDebt",
            "TakeDebt",
            "CloseDebt",
            "CheckSolvency",
            "SetSlack",
            "SetPauseLevel",
            "ApplyPending",
            "CancelPending",
            "AcceptHostOracle",
        ]
    );
}

/// Writes Borsh values from their IDL description only.
struct Writer<'a> {
    idl: &'a SpelIdl,
    /// splitmix64 state.
    seed: u64,
    out: Vec<u8>,
}

impl Writer<'_> {
    fn next(&mut self) -> u64 {
        self.seed = self.seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.seed;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, limit: usize) -> usize {
        let limit = u64::try_from(limit).expect("a small count");
        usize::try_from(self.next().checked_rem(limit).expect("not zero")).expect("small")
    }

    fn raw(&mut self, bytes: usize) {
        for _ in 0..bytes {
            let [byte, ..] = self.next().to_le_bytes();
            self.out.push(byte);
        }
    }

    fn fields(&mut self, fields: &[IdlField]) {
        for field in fields {
            self.value(&field.type_);
        }
    }

    fn value(&mut self, ty: &IdlType) {
        match ty {
            IdlType::Primitive(name) => match name.as_str() {
                "bool" => {
                    let bit = self.below(2);
                    self.out.push(u8::try_from(bit).expect("0 or 1"));
                }
                "u8" | "i8" => self.raw(1),
                "u16" | "i16" => self.raw(2),
                "u32" | "i32" => self.raw(4),
                "u64" | "i64" => self.raw(8),
                "u128" | "i128" => self.raw(16),
                "account_id" => self.raw(32),
                other => panic!("the engine's IDL did not use `{other}` when this was written"),
            },
            IdlType::Array { array: (inner, n) } => (0..*n).for_each(|_| self.value(inner)),
            IdlType::Vec { vec } => {
                let len = self.below(4);
                self.out
                    .extend(u32::try_from(len).expect("small").to_le_bytes());
                (0..len).for_each(|_| self.value(vec));
            }
            IdlType::Option { option } => {
                let some = self.below(2) == 1;
                self.out.push(u8::from(some));
                if some {
                    self.value(option);
                }
            }
            IdlType::Defined { defined } => self.named(defined),
        }
    }

    fn named(&mut self, name: &str) {
        let idl = self.idl;
        let def = idl.type_def(name).expect("the IDL describes its types");
        if def.kind == "struct" {
            return self.fields(&def.fields);
        }
        let index = self.below(def.variants.len());
        self.out.push(u8::try_from(index).expect("a Borsh tag"));
        self.fields(&def.variants.get(index).expect("in range").fields);
    }
}

/// `bytes` are exactly one `T`, and `T` writes them back unchanged.
fn assert_reads<T: BorshDeserialize + borsh::BorshSerialize>(what: &str, bytes: &[u8]) {
    let value = borsh::from_slice::<T>(bytes)
        .unwrap_or_else(|e| panic!("{what}: the engine cannot read bytes made from the IDL: {e}"));
    assert!(
        borsh::to_vec(&value).expect("encodes") == bytes,
        "{what}: the engine writes other bytes than it read"
    );
}

/// [`assert_reads`] for one type.
type Reads = fn(&str, &[u8]);

const ROUNDS: u64 = 200;

#[test]
fn the_engine_reads_every_message_made_from_the_idl() {
    let idl = committed();
    assert_eq!(idl.messages.len(), 54, "a new message needs a new IDL");
    for message in &idl.messages {
        for seed in 0..ROUNDS {
            let mut writer = Writer {
                idl: &idl,
                seed,
                out: vec![message.tag],
            };
            writer.fields(&message.fields);
            let bytes = writer.out;
            assert_reads::<EngineMsg>(&message.name, &bytes);
            // The variant name too: `Bid { .. }` in Rust is `Bid` in the IDL.
            let rust = format!(
                "{:?}",
                EngineMsg::try_from_slice(&bytes).expect("just read")
            );
            let variant = rust.split([' ', '{']).next();
            assert_eq!(variant, Some(message.name.as_str()));
        }
    }
}

#[test]
fn the_engine_reads_every_state_made_from_the_idl() {
    let idl = committed();
    assert_eq!(idl.state_types, idl_gen::STATES);
    let read: [(&str, Reads); 7] = [
        ("ConfigState", assert_reads::<ConfigState>),
        ("CollateralState", assert_reads::<CollateralState>),
        ("AccountingState", assert_reads::<AccountingState>),
        (
            "LiquidationRecordState",
            assert_reads::<LiquidationRecordState>,
        ),
        ("AuctionState", assert_reads::<AuctionState>),
        ("SurplusAuctionState", assert_reads::<SurplusAuctionState>),
        ("DebtAuctionState", assert_reads::<DebtAuctionState>),
    ];
    for (name, assert_reads) in read {
        for seed in 0..ROUNDS {
            let mut writer = Writer {
                idl: &idl,
                seed,
                out: Vec::new(),
            };
            writer.named(name);
            assert_reads(name, &writer.out);
        }
    }
}

/// The two argument structs have hand-written encodings, so a swap of two fields of one type would
/// pass the tests above. Each field gets a value of its own here and must come back under its name.
#[test]
fn hand_written_encodings_keep_the_field_names() {
    let idl = committed();
    let params = EngineParamsArgs {
        global_cap: 1,
        freeze_on_bad_debt: true,
        bad_debt_freeze_threshold: 2,
        protocol_token_enabled: false,
        protocol_token_ref_price: 3,
        ref_oracle_enabled: true,
        ref_oracle_max_age_ms: 4,
        surplus_buffer_target: 5,
        surplus_lot: 6,
        surplus_delay_ms: 7,
        surplus_premium_bps: 8,
        surplus_max_discount_bps: 9,
        debt_lot: 10,
        debt_initial_discount_bps: 11,
        debt_growth: vec![12],
        surplus_decay: vec![13],
        max_mint_per_auction: 14,
        min_take: 15,
        system_ttl_ms: 16,
    };
    let bytes = borsh::to_vec(&params).expect("encodes");
    let decoded = decode_named(&bytes, "EngineParamsArgs", &idl).expect("SPEL decodes it");
    let expected = serde_json::json!({
        "global_cap": "1", "freeze_on_bad_debt": true, "bad_debt_freeze_threshold": "2",
        "protocol_token_enabled": false, "protocol_token_ref_price": "3",
        "ref_oracle_enabled": true, "ref_oracle_max_age_ms": "4", "surplus_buffer_target": "5",
        "surplus_lot": "6", "surplus_delay_ms": "7", "surplus_premium_bps": 8,
        "surplus_max_discount_bps": 9, "debt_lot": "10", "debt_initial_discount_bps": 11,
        "debt_growth": [12], "surplus_decay": [13], "max_mint_per_auction": "14",
        "min_take": "15", "system_ttl_ms": "16",
    });
    assert_eq!(decoded, expected);

    let args = CollateralArgs {
        oracle_scale: 1,
        max_oracle_age_ms: 2,
        max_conf_bps: 3,
        band_lo_bps: 4,
        band_hi_bps: 5,
        penalty_bps: 6,
        tip: 7,
        chip_bps: 8,
        reward_cap: 9,
        debt_floor: 10,
        min_bid: 11,
        type_cap: 12,
        schedule: vec![13],
        admin_paused: true,
    };
    let bytes = borsh::to_vec(&args).expect("encodes");
    let decoded = decode_named(&bytes, "CollateralArgs", &idl).expect("SPEL decodes it");
    let expected = serde_json::json!({
        "oracle_scale": 1, "max_oracle_age_ms": "2", "max_conf_bps": 3, "band_lo_bps": 4,
        "band_hi_bps": 5, "penalty_bps": 6, "tip": "7", "chip_bps": 8, "reward_cap": "9",
        "debt_floor": "10", "min_bid": "11", "type_cap": "12", "schedule": [13],
        "admin_paused": true,
    });
    assert_eq!(decoded, expected);
}

/// What a client gets out of the IDL for the message bidders send.
#[test]
fn spel_decodes_a_bid_with_its_names() {
    let id = |byte| AccountId::new([byte; 32]);
    let bid = EngineMsg::Bid {
        bidder: id(1),
        collateral_to: id(2),
        config: id(3),
        collateral_def: id(4),
        position: id(5),
        nonce: 6,
        max_debt_in: u128::MAX,
        min_collateral_out: 7,
        now_ms: u64::MAX,
    };
    let bytes = borsh::to_vec(&bid).expect("encodes");
    let (name, fields) = decode_message(&bytes, &committed()).expect("SPEL decodes it");
    assert_eq!(name, "Bid");
    assert_eq!(
        fields,
        serde_json::json!({
            "bidder": id(1).to_string(), "collateral_to": id(2).to_string(),
            "config": id(3).to_string(), "collateral_def": id(4).to_string(),
            "position": id(5).to_string(), "nonce": "6", "max_debt_in": u128::MAX.to_string(),
            "min_collateral_out": "7", "now_ms": u64::MAX.to_string(),
        })
    );
}
