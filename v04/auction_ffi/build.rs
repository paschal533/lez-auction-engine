//! Regenerates `include/auction_ffi.h` from the `extern "C"` items of `src/lib.rs`.
//! The header is committed; `tests/abi.rs` fails when it is stale.

use std::{env, path::PathBuf};

fn main() {
    let dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"));
    let header =
        PathBuf::from(env::var("OUT_DIR").expect("cargo sets OUT_DIR")).join("auction_ffi.h");
    println!("cargo:rerun-if-changed=src/lib.rs");
    println!("cargo:rerun-if-changed=cbindgen.toml");
    cbindgen::generate(&dir)
        .expect("cbindgen reads src/lib.rs")
        .write_to_file(header);
}
