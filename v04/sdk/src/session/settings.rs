//! Session settings a public chain needs: the secret that signer keys derive from on a remote
//! sequencer, the inclusion timeout, the confirmation depth and the resends of a timed instruction.
//!
//! Nothing here prints the secret or a key: errors name the file and the variable, never what is
//! in them.

use std::{
    env::{self, VarError},
    ffi::OsString,
    fs,
    path::Path,
    time::Duration,
};

use lee::signature::PublicAccountSecret;
use sha2::{Digest as _, Sha256};

use super::Res;
use crate::{depth::MAX_CONFIRM_DEPTH, resend::MAX_TIMED_RESENDS};

const SECRET_FILE_VAR: &str = "SESSION_SECRET_FILE";
const TIMEOUT_VAR: &str = "INCLUSION_TIMEOUT_S";
const DEFAULT_INCLUSION_TIMEOUT_S: u64 = 180;
const MAX_INCLUSION_TIMEOUT_S: u64 = 3_600;
const DEPTH_VAR: &str = "CONFIRM_DEPTH";
const DEFAULT_CONFIRM_DEPTH: u64 = 0;
const RESENDS_VAR: &str = "TIMED_RESENDS";
const FLOOR_VAR: &str = "PAYER_FLOOR";
const DEFAULT_TIMED_RESENDS: u32 = 0;
const SECRET_HEX_LEN: usize = 64;

/// The account secret: SHA-256 of the 32 secret bytes (if any) followed by `tag/label` as UTF-8.
/// Without a secret this is the local derivation, byte for byte.
#[must_use]
pub fn derive_key_with(secret: Option<&[u8; 32]>, tag: &str, label: &str) -> PublicAccountSecret {
    let mut hasher = Sha256::new();
    if let Some(secret) = secret {
        hasher.update(secret);
    }
    hasher.update(format!("{tag}/{label}").as_bytes());
    PublicAccountSecret::new(hasher.finalize().into())
}

/// The session secret for a sequencer at `url`: the 32 bytes in the file `SESSION_SECRET_FILE`
/// names (64 hex characters, a trailing newline allowed), whatever the host. With the variable
/// unset, `None` for a loopback host (`127.0.0.1`, `localhost`, `[::1]`) and an error for any
/// other, since the session tag alone is not a secret.
///
/// # Errors
/// If the file is missing or malformed, or the variable is unset and `url` is not a loopback
/// `http(s)` URL.
pub fn session_secret(url: &str) -> Res<Option<[u8; 32]>> {
    secret_from(url, env::var_os(SECRET_FILE_VAR))
}

fn secret_from(url: &str, file: Option<OsString>) -> Res<Option<[u8; 32]>> {
    if let Some(path) = file {
        return read_secret_file(Path::new(&path)).map(Some);
    }
    if is_loopback(url)? {
        return Ok(None);
    }
    Err(format!(
        "the sequencer is not on a loopback host: {SECRET_FILE_VAR} must name a file holding the \
         session secret (64 hex characters), because the session tag alone is not a secret"
    )
    .into())
}

fn read_secret_file(path: &Path) -> Res<[u8; 32]> {
    let shown = path.display();
    let text =
        fs::read_to_string(path).map_err(|err| format!("{SECRET_FILE_VAR} {shown}: {err}"))?;
    let hex = text.strip_suffix('\n').unwrap_or(&text);
    let hex = hex.strip_suffix('\r').unwrap_or(hex);
    let malformed = || {
        format!(
            "{SECRET_FILE_VAR} {shown}: the file must hold exactly {SECRET_HEX_LEN} hex \
             characters (a trailing newline is allowed)"
        )
    };
    if hex.len() != SECRET_HEX_LEN || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(malformed().into());
    }
    let mut secret = [0u8; 32];
    let (pairs, _) = hex.as_bytes().as_chunks::<2>();
    for (slot, pair) in secret.iter_mut().zip(pairs) {
        let digits = std::str::from_utf8(pair).map_err(|_| malformed())?;
        *slot = u8::from_str_radix(digits, 16).map_err(|_| malformed())?;
    }
    Ok(secret)
}

/// Whether the `http(s)` URL `url` names `127.0.0.1`, `localhost` or `[::1]` (any port).
fn is_loopback(url: &str) -> Res<bool> {
    let not_http = || "the sequencer URL is not an http:// or https:// URL with a host";
    let rest = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))
        .ok_or_else(not_http)?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host_port = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let (host, port) = if let Some(bracketed) = host_port.strip_prefix('[') {
        let (inside, after) = bracketed.split_once(']').ok_or_else(not_http)?;
        (
            format!("[{inside}]"),
            after
                .strip_prefix(':')
                .or_else(|| after.is_empty().then_some("")),
        )
    } else {
        match host_port.split_once(':') {
            Some((host, port)) => (host.to_owned(), Some(port)),
            None => (host_port.to_owned(), Some("")),
        }
    };
    let port_ok = match port {
        None => false,
        Some("") => true,
        Some(digits) => digits.parse::<u16>().is_ok() && digits.bytes().all(|b| b.is_ascii_digit()),
    };
    if host.is_empty() || host == "[]" || !port_ok {
        return Err(not_http().into());
    }
    Ok(["127.0.0.1", "localhost", "[::1]"].contains(&host.to_ascii_lowercase().as_str()))
}

/// The balance the payer must keep, from `PAYER_FLOOR`; `None` while it is unset.
///
/// # Errors
/// If the variable is set to anything but a whole number.
pub fn payer_floor() -> Res<Option<u128>> {
    match env::var(FLOOR_VAR) {
        Ok(raw) => floor_from(Some(&raw)),
        Err(VarError::NotPresent) => floor_from(None),
        Err(VarError::NotUnicode(_)) => Err(format!("{FLOOR_VAR} is not valid UTF-8").into()),
    }
}

fn floor_from(raw: Option<&str>) -> Res<Option<u128>> {
    raw.map(|raw| {
        raw.parse::<u128>()
            .map_err(|_| format!("{FLOOR_VAR}={raw:?} must be a whole number (digits only)").into())
    })
    .transpose()
}

/// The whole number of milliseconds in the environment variable `name`, else `default` when it
/// is unset. A variable that is set but empty is an error, not the default.
///
/// # Errors
/// If the variable is set to anything but a whole number that fits `u64`, or is not UTF-8.
pub fn env_ms(name: &str, default: u64) -> Res<u64> {
    match env::var(name) {
        Ok(raw) => ms_from(name, Some(&raw), default),
        Err(VarError::NotPresent) => ms_from(name, None, default),
        Err(VarError::NotUnicode(_)) => Err(format!("{name} is not valid UTF-8").into()),
    }
}

fn ms_from(name: &str, raw: Option<&str>, default: u64) -> Res<u64> {
    let Some(raw) = raw else {
        return Ok(default);
    };
    raw.parse::<u64>().map_err(|_| {
        format!("{name}={raw:?} must be a whole number of milliseconds (digits only)").into()
    })
}

/// How long a sent transaction is waited for: `INCLUSION_TIMEOUT_S` seconds, default 180,
/// from 1 to 3,600.
///
/// # Errors
/// If the variable is set to anything else.
pub fn inclusion_timeout() -> Res<Duration> {
    match env::var(TIMEOUT_VAR) {
        Ok(raw) => timeout_from(Some(&raw)),
        Err(VarError::NotPresent) => timeout_from(None),
        Err(VarError::NotUnicode(_)) => Err(format!("{TIMEOUT_VAR} is not valid UTF-8").into()),
    }
}

fn timeout_from(raw: Option<&str>) -> Res<Duration> {
    let Some(raw) = raw else {
        return Ok(Duration::from_secs(DEFAULT_INCLUSION_TIMEOUT_S));
    };
    match raw.parse::<u64>() {
        Ok(secs) if (1..=MAX_INCLUSION_TIMEOUT_S).contains(&secs) => Ok(Duration::from_secs(secs)),
        _ => Err(format!(
            "{TIMEOUT_VAR}={raw:?} must be a whole number of seconds from 1 to {MAX_INCLUSION_TIMEOUT_S}"
        )
        .into()),
    }
}

/// How many blocks past its own a sent transaction's block must be before the transaction counts
/// as landed ([`crate::depth`]): `CONFIRM_DEPTH`, default 0 (the first block that lists it, right
/// for a standalone sequencer), at most [`MAX_CONFIRM_DEPTH`].
///
/// # Errors
/// If the variable is set to anything else.
pub fn confirm_depth() -> Res<u64> {
    match env::var(DEPTH_VAR) {
        Ok(raw) => depth_from(Some(&raw)),
        Err(VarError::NotPresent) => depth_from(None),
        Err(VarError::NotUnicode(_)) => Err(format!("{DEPTH_VAR} is not valid UTF-8").into()),
    }
}

fn depth_from(raw: Option<&str>) -> Res<u64> {
    count_from(DEPTH_VAR, raw, DEFAULT_CONFIRM_DEPTH, MAX_CONFIRM_DEPTH)
}

/// How many times a timed instruction that reverted on its time claim is sent again with a fresh
/// claim ([`crate::resend`], [`super::Live::run_timed`]): `TIMED_RESENDS`, default 0 (never: a
/// revert ends the run, as it always did), at most [`MAX_TIMED_RESENDS`]. Each resend is a new
/// transaction with its own fee, and the reverted one was charged too.
///
/// # Errors
/// If the variable is set to anything else.
pub fn timed_resends() -> Res<u32> {
    match env::var(RESENDS_VAR) {
        Ok(raw) => resends_from(Some(&raw)),
        Err(VarError::NotPresent) => resends_from(None),
        Err(VarError::NotUnicode(_)) => Err(format!("{RESENDS_VAR} is not valid UTF-8").into()),
    }
}

fn resends_from(raw: Option<&str>) -> Res<u32> {
    let max = u64::from(MAX_TIMED_RESENDS);
    let count = count_from(RESENDS_VAR, raw, u64::from(DEFAULT_TIMED_RESENDS), max)?;
    Ok(u32::try_from(count)?)
}

/// A whole number from 0 to `max` in the setting `var`; unset, `default`.
fn count_from(var: &str, raw: Option<&str>, default: u64, max: u64) -> Res<u64> {
    let Some(raw) = raw else {
        return Ok(default);
    };
    match raw.parse::<u64>() {
        Ok(count) if count <= max && !raw.starts_with('+') => Ok(count),
        _ => Err(format!("{var}={raw:?} must be a whole number from 0 to {max}").into()),
    }
}

#[cfg(test)]
mod tests {
    use std::{ffi::OsString, fs, path::PathBuf, time::Duration};

    use super::{
        MAX_CONFIRM_DEPTH, MAX_TIMED_RESENDS, depth_from, derive_key_with, floor_from, ms_from,
        resends_from, secret_from, timeout_from,
    };
    use crate::session::derive_key;

    #[test]
    fn the_payer_floor_is_absent_unless_set_and_refuses_what_is_not_a_number() {
        assert_eq!(floor_from(None).expect("unset"), None);
        assert_eq!(
            floor_from(Some("620000000")).expect("set"),
            Some(620_000_000)
        );
        assert_eq!(floor_from(Some("0")).expect("zero"), Some(0));
        for bad in ["", "620e6", "-1", " 5", "5 "] {
            let err = floor_from(Some(bad)).expect_err(bad).to_string();
            assert!(err.contains("PAYER_FLOOR"), "{err}");
        }
    }

    fn key_bytes(secret: Option<&[u8; 32]>, tag: &str, label: &str) -> [u8; 32] {
        *derive_key_with(secret, tag, label).value()
    }

    /// A file under the temp directory with `contents`, removed by the caller.
    fn temp_file(name: &str, contents: &str) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("p15-t2-{}-{}-{name}", std::process::id(), line!()));
        fs::write(&path, contents).expect("the temp file is written");
        path
    }

    fn secret_in(contents: &str, name: &str) -> Result<Option<[u8; 32]>, String> {
        let path = temp_file(name, contents);
        let got = secret_from("https://testnet.lez.logos.co", Some(OsString::from(&path)))
            .map_err(|err| err.to_string());
        fs::remove_file(&path).expect("the temp file is removed");
        got
    }

    #[test]
    fn a_secret_changes_every_derived_key() {
        let s = [7u8; 32];
        assert_ne!(
            key_bytes(Some(&s), "t", "admin"),
            *derive_key("t", "admin").value()
        );
        assert_ne!(
            key_bytes(Some(&s), "t", "admin"),
            key_bytes(Some(&[8u8; 32]), "t", "admin")
        );
        assert_eq!(
            key_bytes(None, "t", "admin"),
            *derive_key("t", "admin").value()
        );
    }

    #[test]
    fn a_remote_sequencer_needs_a_session_secret() {
        for local in [
            "http://127.0.0.1:3040",
            "http://localhost:3040",
            "http://[::1]:3040",
            "https://localhost",
            "http://127.0.0.1",
        ] {
            assert!(
                secret_from(local, None)
                    .expect("loopback needs no secret")
                    .is_none(),
                "{local}"
            );
        }
        for remote in [
            "https://testnet.lez.logos.co",
            "http://10.0.0.1:3040",
            "http://127.0.0.1.evil.example",
            "http://localhost.evil.example",
            "http://127.0.0.1@evil.example",
        ] {
            let Err(err) = secret_from(remote, None) else {
                panic!("{remote} must need a secret");
            };
            assert!(err.to_string().contains("SESSION_SECRET_FILE"), "{remote}");
        }
        for unparsed in ["", "not a url", "ftp://localhost", "http://", "http://[::1"] {
            assert!(secret_from(unparsed, None).is_err(), "{unparsed:?}");
        }
    }

    #[test]
    fn a_set_secret_file_is_used_on_any_host() {
        let hex = "ab".repeat(32);
        let path = temp_file("loopback", &hex);
        let on_loopback = secret_from("http://127.0.0.1:3040", Some(OsString::from(&path)));
        fs::remove_file(&path).expect("the temp file is removed");
        assert_eq!(on_loopback.expect("a secret").expect("some"), [0xab; 32]);
    }

    #[test]
    fn a_session_secret_file_must_be_64_hex_characters() {
        let hex = "0f".repeat(32);
        assert_eq!(secret_in(&hex, "ok"), Ok(Some([0x0f; 32])));
        assert_eq!(secret_in(&format!("{hex}\n"), "lf"), Ok(Some([0x0f; 32])));
        assert_eq!(
            secret_in(&format!("{hex}\r\n"), "crlf"),
            Ok(Some([0x0f; 32]))
        );
        let upper = "AB".repeat(32);
        assert_eq!(secret_in(&upper, "upper"), Ok(Some([0xab; 32])));
        let short = "0".repeat(63);
        let non_hex = "g".repeat(64);
        let long = "0".repeat(65);
        for (name, bad) in [
            ("short", short.as_str()),
            ("non-hex", non_hex.as_str()),
            ("long", long.as_str()),
            ("empty", ""),
            ("two-lines", "00\n00\n"),
        ] {
            let Err(err) = secret_in(bad, name) else {
                panic!("{name} must be refused");
            };
            assert!(err.contains("SESSION_SECRET_FILE"), "{name}: {err}");
            assert!(
                err.contains("p15-t2-"),
                "{name}: the error names the path: {err}"
            );
            assert!(
                !err.contains(bad) || bad.is_empty(),
                "{name}: the error repeats the contents"
            );
        }
    }

    #[test]
    fn a_missing_secret_file_is_an_error_naming_the_path() {
        let path = std::env::temp_dir().join("p15-t2-no-such-secret-file");
        let Err(err) = secret_from("http://127.0.0.1:3040", Some(OsString::from(&path))) else {
            panic!("a missing file must be an error");
        };
        assert!(err.to_string().contains("p15-t2-no-such-secret-file"));
    }

    #[test]
    fn the_inclusion_timeout_defaults_to_180_and_refuses_zero() {
        let secs = |raw: Option<&str>| timeout_from(raw).map(|d| d.as_secs());
        assert_eq!(secs(None).expect("default"), 180);
        assert_eq!(
            timeout_from(Some("900")).expect("900"),
            Duration::from_secs(900)
        );
        assert_eq!(secs(Some("1")).expect("1"), 1);
        assert_eq!(secs(Some("3600")).expect("3600"), 3_600);
        for bad in ["0", "3601", "x", "", "-5", "1.5", " 5"] {
            let Err(err) = timeout_from(Some(bad)) else {
                panic!("{bad:?} must be refused");
            };
            assert!(err.to_string().contains("INCLUSION_TIMEOUT_S"), "{bad:?}");
        }
    }

    #[test]
    fn the_confirmation_depth_defaults_to_0_and_refuses_what_is_not_a_block_count() {
        assert_eq!(depth_from(None).expect("default"), 0);
        assert_eq!(depth_from(Some("0")).expect("0"), 0);
        assert_eq!(depth_from(Some("16")).expect("16"), 16);
        assert_eq!(depth_from(Some("64")).expect("64"), MAX_CONFIRM_DEPTH);
        for bad in ["65", "x", "", "-1", "1.5", " 5", "+5"] {
            let Err(err) = depth_from(Some(bad)) else {
                panic!("{bad:?} must be refused");
            };
            assert!(err.to_string().contains("CONFIRM_DEPTH"), "{bad:?}");
        }
    }

    #[test]
    fn timed_resends_default_to_0_and_refuse_what_is_not_a_count() {
        assert_eq!(resends_from(None).expect("default"), 0);
        assert_eq!(resends_from(Some("2")).expect("2"), 2);
        assert_eq!(resends_from(Some("4")).expect("4"), MAX_TIMED_RESENDS);
        for bad in ["5", "x", "", "-1", "1.5", " 1", "+1"] {
            let Err(err) = resends_from(Some(bad)) else {
                panic!("{bad:?} must be refused");
            };
            assert!(err.to_string().contains("TIMED_RESENDS"), "{bad:?}");
        }
    }

    #[test]
    fn a_millisecond_setting_defaults_parses_and_names_the_variable_on_error() {
        assert_eq!(
            ms_from("TIER2_X_MS", None, 40_000).expect("default"),
            40_000
        );
        assert_eq!(
            ms_from("TIER2_X_MS", Some("250000"), 40_000).expect("set"),
            250_000
        );
        assert_eq!(ms_from("TIER2_X_MS", Some("0"), 40_000).expect("zero"), 0);
        for bad in ["x", "", "  ", "-5", "1.5", " 5", "18446744073709551616"] {
            let Err(err) = ms_from("TIER2_X_MS", Some(bad), 40_000) else {
                panic!("{bad:?} must be refused");
            };
            assert!(err.to_string().contains("TIER2_X_MS"), "{bad:?}: {err}");
        }
    }
}
