//! `fit_gas`: the 20 % margin over the simulated cycles and the cap `MAX_GAS_EXEC`.

use sdk::{MAX_GAS_EXEC, SdkError, fit_gas};

#[test]
fn fit_gas_adds_twenty_percent_and_caps() {
    assert_eq!(fit_gas(0).expect("fits"), 0);
    assert_eq!(fit_gas(1).expect("fits"), 2);
    assert_eq!(fit_gas(100).expect("fits"), 120);
    assert_eq!(fit_gas(1_234_567).expect("fits"), 1_481_481);
    assert_eq!(fit_gas(8_333_333).expect("fits"), MAX_GAS_EXEC);
    assert_eq!(MAX_GAS_EXEC, 10_000_000);
    assert!(matches!(
        fit_gas(8_333_334),
        Err(SdkError::GasAboveCap {
            gas: 10_000_001,
            ..
        })
    ));
    assert!(matches!(
        fit_gas(u64::MAX),
        Err(SdkError::GasAboveCap { .. })
    ));
}
