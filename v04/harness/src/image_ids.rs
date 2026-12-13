//! The image ids of the five guests a public-network run deploys, as the `methods` crate reports
//! them. `sdk`'s probe prints them (`PRINT_LOCAL_IMAGE_IDS=1`) so `testnet.sh --verify` can compare
//! them with what the node holds.

/// `(name, image id)` for each deployed guest, in deploy order; the names are those of
/// `scripts/testnet.sh` (`GUEST_ORDER`).
pub fn deployed_guest_image_ids() -> [(&'static str, [u32; 8]); 5] {
    [
        ("token", methods::TOKEN_ID),
        ("oracle", methods::ORACLE_ID),
        ("mock_host", methods::MOCK_HOST_ID),
        ("relay", methods::RELAY_ID),
        ("engine", methods::ENGINE_ID),
    ]
}
