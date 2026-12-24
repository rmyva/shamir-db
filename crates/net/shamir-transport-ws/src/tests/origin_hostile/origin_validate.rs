//! Watchdog semantics: each case runs on a dedicated 32 MiB worker thread
//! with a 30 s deadline; a CPU loop that never awaits cannot be preempted
//! by it, only detected (the case name and input hex are reported on
//! expiry). Hostile matrix for the public `validate_origin` (task 304).
//!
//! The brief's generic byte-parser oracle does not fully map here: this
//! surface is `&str`/HTTP-header typed, so non-UTF-8 replacements
//! (0x80/0xff obs-text) cannot be fed to `validate_origin` directly;
//! they are driven through the HTTP upgrade in `handshake_hostile.rs`.
//! The policy has no separate normalize step, so the accepted-mutation
//! stability oracle reduces to idempotence (two calls agree) plus the
//! exact NotAllowed copy asserted verbatim.
use std::sync::mpsc;
use std::time::Duration;

use super::alloc_guard::counted;
use crate::browser::{validate_origin, BrowserOriginPolicy, OriginRejected};

const WATCHDOG: Duration = Duration::from_secs(30);

/// Test-only xorshift PRNG, fixed seed; std only, deterministic.
struct Xorshift(u64);

impl Xorshift {
    fn new(seed: u64) -> Self {
        Self(seed | 1)
    }

    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    /// Deterministic printable-ASCII string of `len` bytes.
    fn ascii(&mut self, len: usize) -> String {
        (0..len)
            .map(|_| (b'!' + (self.next() % 90) as u8) as char)
            .collect()
    }
}

fn hex_head(input: &str) -> String {
    let bytes = input.as_bytes();
    let n = bytes.len().min(128);
    bytes[..n]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join("")
}

/// Shared assertion context: case, offset, byte and input hex (<=128 B).
fn case_msg(case: &str, offset: Option<usize>, byte: Option<u8>, input: &str, why: &str) -> String {
    let offset = offset.map_or_else(|| "n/a".to_string(), |o| o.to_string());
    let byte = byte.map_or_else(|| "n/a".to_string(), |b| format!("0x{b:02x}"));
    format!(
        "case {case} offset={offset} byte={byte} hex={}: {why}",
        hex_head(input)
    )
}

/// Run `f` under the 30 s watchdog; a timeout reports the case name and
/// input hex (a CPU loop that never awaits cannot be preempted); a
/// disconnected channel reports the worker panic, never as a timeout.
fn guarded<T: Send + 'static>(
    case: &str,
    input: &str,
    f: impl FnOnce() -> T + Send + 'static,
) -> T {
    let hex = hex_head(input);
    let case = case.to_string();
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(move || {
            let _ = tx.send(f());
        })
        .expect("spawn watchdog worker");
    match rx.recv_timeout(WATCHDOG) {
        Ok(value) => value,
        Err(mpsc::RecvTimeoutError::Timeout) => panic!(
            "watchdog expired (30s) on case {case}; input hex: {hex}; \
             note: a CPU loop that never awaits cannot be preempted"
        ),
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            panic!("worker panicked on case {case}; input hex: {hex}")
        }
    }
}

fn allowlist() -> BrowserOriginPolicy {
    BrowserOriginPolicy::allow([
        "https://app.example.com",
        "https://*.example.com",
        "http://localhost:8080",
        "https://198.51.100.7",
        "https://[2001:db8::1]:443",
        "https://xn--bcher-kva.com",
    ])
}

/// Accepted-seed control: every documented accepted form (exact, punycode
/// label, wildcard, port, IPv4, IPv6) validates Ok, twice (idempotence in
/// place of a normalization oracle).
#[test]
fn accepted_forms_validate_ok_stably() {
    let policy = allowlist();
    for origin in [
        "https://app.example.com",
        "https://api.example.com",
        "http://localhost:8080",
        "https://198.51.100.7",
        "https://[2001:db8::1]:443",
        "https://xn--bcher-kva.com",
    ] {
        let out = guarded("accepted-control", origin, {
            let policy = policy.clone();
            move || validate_origin(&policy, Some(origin))
        });
        assert_eq!(
            out,
            Ok(()),
            "{}",
            case_msg("accepted-control", None, None, origin, "expected Ok")
        );
        let again = guarded("accepted-control-idempotence", origin, {
            let policy = policy.clone();
            move || validate_origin(&policy, Some(origin))
        });
        assert_eq!(
            out,
            again,
            "{}",
            case_msg(
                "accepted-control-idempotence",
                None,
                None,
                origin,
                "second call differs"
            )
        );
    }
}

/// Missing header is a typed `Missing` refusal.
#[test]
fn missing_origin_is_typed_missing() {
    let policy = allowlist();
    let out = guarded("missing-origin", "<absent>", {
        let policy = policy.clone();
        move || validate_origin(&policy, None)
    });
    assert_eq!(
        out,
        Err(OriginRejected::Missing),
        "{}",
        case_msg("missing-origin", None, None, "<absent>", "expected Missing")
    );
}

/// Hostile string matrix: every row is a typed `NotAllowed` refusal
/// (never a panic), under the watchdog, with the rejected text copied
/// back verbatim.
#[test]
fn hostile_origin_matrix_is_typed_not_allowed() {
    let policy = allowlist();
    let host253: String =
        "a".repeat(63) + "." + &"a".repeat(63) + "." + &"a".repeat(63) + "." + &"a".repeat(61);
    let host_len_ctx = || {
        case_msg(
            "host-length-construction",
            None,
            None,
            &host253,
            &format!("host253 must be exactly 253 chars, got {}", host253.len()),
        )
    };
    assert_eq!(host253.len(), 253, "{}", host_len_ctx());
    let host254 = host253.clone() + "a";
    let rows: Vec<(&str, String)> = vec![
        ("empty", String::new()),
        ("no-scheme", "app.example.com".to_string()),
        ("scheme-case", "HTTPS://app.example.com".to_string()),
        ("unknown-scheme", "ftp://app.example.com".to_string()),
        ("ws-scheme", "wss://app.example.com".to_string()),
        ("empty-host", "https://".to_string()),
        ("port-0", "https://h:0".to_string()),
        ("port-65535", "https://h:65535".to_string()),
        ("port-65536", "https://h:65536".to_string()),
        ("port-overflow", "https://h:99999".to_string()),
        ("port-non-numeric", "https://h:abc".to_string()),
        ("port-leading-zero", "https://h:007".to_string()),
        ("port-empty", "https://h:".to_string()),
        ("userinfo", "https://user@app.example.com".to_string()),
        ("ipv6-zone", "https://[fe80::1%25eth0]:443".to_string()),
        ("ipv6-not-ip", "https://[not-an-ip]:443".to_string()),
        ("trailing-dot", "https://app.example.com.".to_string()),
        ("nul", "https://app.example.com\0".to_string()),
        ("ctl-char", "https://app.example.com\u{1}".to_string()),
        ("leading-space", " https://app.example.com".to_string()),
        ("inner-space", "https://app.example .com".to_string()),
        ("non-ascii-idn", "https://ü.example.com".to_string()),
        ("null-literal", "null".to_string()),
        ("repeated-slash", "https://app.example.com//x".to_string()),
        ("path-traversal", "https://app.example.com/../x".to_string()),
        (
            "encoded-traversal",
            "https://app.example.com/%2e%2e".to_string(),
        ),
        ("host-253-not-allowlisted", format!("https://{host253}")),
        ("host-254", format!("https://{host254}")),
    ];
    for (case, origin) in rows {
        let out = guarded(case, &origin, {
            let policy = policy.clone();
            let origin = origin.clone();
            move || validate_origin(&policy, Some(&origin))
        });
        match out {
            Err(OriginRejected::NotAllowed(text)) => {
                assert_eq!(
                    text,
                    origin,
                    "{}",
                    case_msg(
                        case,
                        None,
                        None,
                        &origin,
                        "rejected text must be copied verbatim"
                    )
                );
            }
            other => panic!(
                "{}",
                case_msg(
                    case,
                    None,
                    None,
                    &origin,
                    &format!("expected NotAllowed, got {other:?}")
                )
            ),
        }
    }
}

/// Host length boundary through the public policy: a 253-char host is a
/// valid origin (matches its own exact allowlist entry), a 254-char host
/// is rejected even when allowlisted (`browser.rs:121` bound).
#[test]
fn host_length_boundary_253_vs_254() {
    let host253: String =
        "a".repeat(63) + "." + &"a".repeat(63) + "." + &"a".repeat(63) + "." + &"a".repeat(61);
    let host254 = host253.clone() + "a";
    let origin253 = format!("https://{host253}");
    let origin254 = format!("https://{host254}");
    let policy = BrowserOriginPolicy::allow([origin253.clone(), origin254.clone()]);
    let accepted = guarded("host-boundary-253", &origin253, {
        let policy = policy.clone();
        let origin253 = origin253.clone();
        move || policy.allows(&origin253)
    });
    assert!(
        accepted,
        "{}",
        case_msg(
            "host-boundary-253",
            None,
            None,
            &origin253,
            "253-char host must stay accepted"
        )
    );
    let rejected = guarded("host-boundary-254", &origin254, {
        let policy = policy.clone();
        let origin254 = origin254.clone();
        move || policy.allows(&origin254)
    });
    assert!(
        !rejected,
        "{}",
        case_msg(
            "host-boundary-254",
            None,
            None,
            &origin254,
            "254-char host must be rejected"
        )
    );
}

/// `BrowserOriginPolicy::allow` silently ignores malformed patterns:
/// a NUL-bearing entry is filtered out (typed via `allowed_count`).
#[test]
fn allow_constructor_drops_malformed_pattern() {
    let bad = "https://app.example.com\0";
    let policy = guarded("malformed-pattern", bad, {
        let bad = bad.to_string();
        move || BrowserOriginPolicy::allow([bad])
    });
    assert_eq!(
        policy.allowed_count(),
        0,
        "{}",
        case_msg(
            "malformed-pattern",
            None,
            None,
            bad,
            "malformed pattern must be dropped"
        )
    );
}

/// Independent test oracle: re-implementation of the documented
/// `browser.rs` policy grammar (exact entries + one-level `*.` wildcard
/// rules plus hostname syntax: label nonempty, <=63, ascii
/// alphanumeric/hyphen only, no leading/trailing hyphen, host <=253;
/// IPv4 exact-only, IPv6 bracket form). It NEVER calls `policy.allows`.
/// IPv4/IPv6 handling is included for completeness but is not exercised
/// by the ASCII seed mutations below.
fn model_origin_syntax(value: &str) -> bool {
    let authority = match value
        .strip_prefix("https://")
        .or_else(|| value.strip_prefix("http://"))
    {
        Some(authority) => authority,
        None => return false,
    };
    if !authority.is_ascii()
        || authority
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b.is_ascii_control() || b"/@?#,\\".contains(&b))
    {
        return false;
    }
    let (host, port) = if let Some(rest) = authority.strip_prefix('[') {
        let Some((ip, suffix)) = rest.split_once(']') else {
            return false;
        };
        if ip.parse::<std::net::Ipv6Addr>().is_err() {
            return false;
        }
        ("", suffix)
    } else {
        match authority.split_once(':') {
            Some((host, port)) => (host, port),
            None => (authority, ""),
        }
    };
    if !port.is_empty() {
        let Some(port) = port.strip_prefix(':') else {
            return false;
        };
        if port.is_empty()
            || !port.bytes().all(|b| b.is_ascii_digit())
            || port.parse::<u16>().is_err()
        {
            return false;
        }
    }
    if authority.starts_with('[') {
        return true;
    }
    let (host, wildcard) = match host.strip_prefix("*.") {
        Some(host) => (host, true),
        None => (host, false),
    };
    if host.is_empty() || host.len() > 253 {
        return false;
    }
    let is_v4 = host.parse::<std::net::Ipv4Addr>().is_ok();
    if wildcard && is_v4 {
        return false;
    }
    if !wildcard && is_v4 {
        return true;
    }
    host.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

/// Model matching: exact entries compare verbatim; a `<scheme>://*.<rest>`
/// pattern matches when the origin has exactly one nonempty label before
/// `.<rest>` and the rest of the syntax constraints above hold.
fn model_pattern_matches(pattern: &str, origin: &str) -> bool {
    if let Some(idx) = pattern.find("//*.") {
        let scheme_prefix = &pattern[..idx + 2];
        let suffix = &pattern[idx + 4..];
        let Some(after_scheme) = origin.strip_prefix(scheme_prefix) else {
            return false;
        };
        let Some(dot_idx) = after_scheme.find('.') else {
            return false;
        };
        &after_scheme[dot_idx + 1..] == suffix && !after_scheme.starts_with('.')
    } else {
        pattern == origin
    }
}

/// The allowlist under test, mirrored from [`allowlist`]; the model sees
/// only this plain list, never a `BrowserOriginPolicy`.
const MODEL_ALLOWLIST: [&str; 6] = [
    "https://app.example.com",
    "https://*.example.com",
    "http://localhost:8080",
    "https://198.51.100.7",
    "https://[2001:db8::1]:443",
    "https://xn--bcher-kva.com",
];

/// Model verdict for an origin under the fixed allowlist.
fn model_verdict(origin: &str) -> Result<(), OriginRejected> {
    if model_origin_syntax(origin)
        && MODEL_ALLOWLIST
            .iter()
            .any(|pattern| model_pattern_matches(pattern, origin))
    {
        Ok(())
    } else {
        Err(OriginRejected::NotAllowed(origin.to_string()))
    }
}

/// Every proper prefix of an accepted seed, and every single-byte
/// replacement (valid-UTF-8 bytes only, since the surface is `&str`) of
/// an accepted seed, must agree with the independent model verdict: for
/// wildcard-accepted variants (e.g. `https://9pp.example.com`) the
/// production `validate_origin` must return the model's `Ok(())`
/// stably (asserted twice), everything else the exact
/// `Err(OriginRejected::NotAllowed(input))`; per-case context keeps the
/// offset, byte and first <=128 input bytes as hex.
#[test]
fn prefixes_and_single_byte_replacements_refused() {
    let policy = allowlist();
    let seed = "https://app.example.com";
    let replacements: [char; 5] = ['\0', '\u{7f}', ' ', '9', '~'];
    for end in 0..seed.len() {
        let prefix = &seed[..end];
        let expected = model_verdict(prefix);
        let out = guarded("prefix", prefix, {
            let policy = policy.clone();
            move || validate_origin(&policy, Some(prefix))
        });
        assert_eq!(
            out,
            expected,
            "{}",
            case_msg(
                "prefix",
                Some(end),
                None,
                prefix,
                &format!("production must match the model verdict {expected:?}")
            )
        );
        if expected.is_ok() {
            // Stability for wildcard-accepted variants: same model and
            // production result on a second pass.
            let again = model_verdict(prefix);
            let out2 = validate_origin(&policy, Some(prefix));
            assert_eq!(
                out2,
                again,
                "{}",
                case_msg(
                    "prefix-stability",
                    Some(end),
                    None,
                    prefix,
                    "second pass differs"
                )
            );
        }
    }
    for byte_at in 0..seed.len() {
        for r in replacements {
            let mut bytes = seed.as_bytes().to_vec();
            if bytes[byte_at] == r as u8 {
                continue; // a flip that does not change the byte is skipped
            }
            bytes[byte_at] = r as u8;
            let mutated = String::from_utf8(bytes).expect("replacement stays UTF-8");
            let expected = model_verdict(&mutated);
            let out = guarded("single-byte", &mutated, {
                let policy = policy.clone();
                let mutated = mutated.clone();
                move || validate_origin(&policy, Some(&mutated))
            });
            assert_eq!(
                out,
                expected,
                "{}",
                case_msg(
                    "single-byte",
                    Some(byte_at),
                    Some(r as u8),
                    &mutated,
                    &format!("production must match the model verdict {expected:?}")
                )
            );
            if expected.is_ok() {
                // Stability for wildcard-accepted variants: repeat the
                // production call and re-apply the same model.
                let again = validate_origin(&policy, Some(&mutated));
                assert_eq!(
                    again,
                    model_verdict(&mutated),
                    "{}",
                    case_msg(
                        "single-byte-stability",
                        Some(byte_at),
                        Some(r as u8),
                        &mutated,
                        "second pass differs"
                    )
                );
            }
        }
    }
}

/// N pseudo-random hostile origins (xorshift, fixed seed): each ends in
/// a typed refusal or a documented Ok, and every case is idempotent.
#[test]
fn pseudo_random_hostile_origins_terminate_typed() {
    let policy = allowlist();
    let mut rng = Xorshift::new(0x3042_1678_90ab_cdef);
    for n in 0..64u32 {
        let len = 1 + (rng.next() % 64) as usize;
        let origin = rng.ascii(len);
        let first = guarded("random", &origin, {
            let policy = policy.clone();
            let origin = origin.clone();
            move || validate_origin(&policy, Some(&origin))
        });
        let again = validate_origin(&policy, Some(&origin));
        assert_eq!(
            first,
            again,
            "{}",
            case_msg("random", Some(n as usize), None, &origin, "not idempotent")
        );
        match &first {
            Ok(()) => {
                let stable = guarded("random-accepted", &origin, {
                    let policy = policy.clone();
                    let origin = origin.clone();
                    move || policy.allows(&origin)
                });
                assert!(
                    stable,
                    "{}",
                    case_msg(
                        "random",
                        Some(n as usize),
                        None,
                        &origin,
                        "validate_origin returned Ok but the policy does not accept it"
                    )
                );
            }
            Err(OriginRejected::NotAllowed(text)) => assert_eq!(
                text,
                &origin,
                "{}",
                case_msg(
                    "random",
                    Some(n as usize),
                    None,
                    &origin,
                    "text must be copied verbatim"
                )
            ),
            Err(OriginRejected::Missing) => panic!(
                "{}",
                case_msg(
                    "random",
                    Some(n as usize),
                    None,
                    &origin,
                    "Some() can never be Missing"
                )
            ),
        }
    }
}

/// A 1 MiB hostile origin: typed refusal, under the watchdog, with the
/// allocated-byte count bounded by the derived cap (2x len + 64, see
/// `alloc_guard.rs`): the only allocation is the rejected-text copy at
/// `browser.rs:188`, never proportional to a declared length up front.
#[test]
fn one_mib_origin_refused_within_allocation_bound() {
    let policy = allowlist();
    let big = format!("https://{}", "a".repeat(1024 * 1024));
    let (out, bytes) = guarded("one-mib", &big, {
        let policy = policy.clone();
        let big = big.clone();
        move || counted(|| validate_origin(&policy, Some(&big)))
    });
    assert_eq!(
        out,
        Err(OriginRejected::NotAllowed(big.clone())),
        "{}",
        case_msg("one-mib", None, None, &big, "expected NotAllowed")
    );
    let bound = big.len() * 2 + 64;
    assert!(
        bytes <= bound,
        "{}",
        case_msg(
            "one-mib",
            None,
            None,
            &big,
            &format!("{bytes} allocated bytes exceed derived bound {bound}")
        )
    );
}
