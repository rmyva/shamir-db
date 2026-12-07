//! Hostile-input matrix for `decode_guest_error` (bindings/raise.rs:14).
//!
//! No `#[global_allocator]` exists in the lib/test target (only
//! benches/wasm_scale/main.rs:37, a separate bench target), so instead of a
//! counting allocator we assert the documented cap is enforced BEFORE
//! allocation: `MAX_GUEST_ERROR_MESSAGE_BYTES` (raise.rs:4) bounds the read
//! (raise.rs:18) and the pre-sized `String::with_capacity(MAX + 13)`
//! (raise.rs:19) — decoded output can never exceed the constant.

use crate::runtime::error::FunctionError;
use crate::tests::hostile_guest::bindings::mutations::{prefixes, random_strings, replacements};
use crate::tests::hostile_guest::bindings::watchdog::{hex_prefix, run_case};
use crate::wasm::bindings::decode_guest_error;

const MAX_GUEST_ERROR_MESSAGE_BYTES: usize = 1024;
/// `" [truncated]"` (raise.rs:37) — the only growth past the constant.
const TRUNCATION_SUFFIX: usize = " [truncated]".len();

/// Seed producer: a real typed error from the crate's own decoder; its
/// message bytes are the accept seed for the mutation matrix.
fn seed_error_message_bytes() -> Vec<u8> {
    let FunctionError::User(message) = decode_guest_error(1, b"seed", 4) else {
        panic!("kind 1 must map to FunctionError::User");
    };
    message.into_bytes()
}

/// Typed-outcome oracle for kind 1 (`User`): every outcome must be
/// `FunctionError::User` whose message respects the constant.
fn assert_user_outcome(name: String, bytes: Vec<u8>) {
    let input_len = bytes.len();
    let input_hex = hex_prefix(&bytes);
    let label = name.clone();
    let diag_hex = input_hex.clone();
    let case = move || {
        let FunctionError::User(message) = decode_guest_error(1, &bytes, bytes.len()) else {
            panic!("case '{label}': kind 1 must map to FunctionError::User; input = [{diag_hex}]");
        };
        assert!(
            message.len() <= MAX_GUEST_ERROR_MESSAGE_BYTES + TRUNCATION_SUFFIX,
            "case '{label}': decoded message {} exceeds the cap constant \
             MAX_GUEST_ERROR_MESSAGE_BYTES (raise.rs:4); input = [{diag_hex}]",
            message.len(),
        );
    };
    run_case(&name, input_len, &input_hex, case);
}

#[test]
fn decode_error_kind_matrix_is_typed() {
    let kinds = [
        (-2, false),
        (0, false),
        (1, true),
        (2, false),
        (3, false),
        (4, false),
        (5, false),
        (i32::MIN, false),
        (i32::MAX, false),
    ];
    for (kind, is_user) in kinds {
        let name = format!("decode_error/kind/{kind}");
        let diag_hex = "73 65 65 64";
        let case = move || {
            let error = decode_guest_error(kind, b"seed", 4);
            if is_user {
                assert!(
                    matches!(error, FunctionError::User(_)),
                    "kind {kind} must map to FunctionError::User, got {error:?}; \
                     input = [{diag_hex}]"
                );
            } else {
                assert!(
                    matches!(error, FunctionError::Compute(_)),
                    "kind {kind} must map to FunctionError::Compute, got {error:?}; \
                     input = [{diag_hex}]"
                );
            }
        };
        run_case(&name, 4, "73 65 65 64", case);
    }
}

/// Declared-length inflation: the read is `min(bytes.len(), declared_len,
/// MAX)` (raise.rs:16-18), so a huge `declared_len` can never read past the
/// slice and the output stays within the constant.
#[test]
fn decode_error_declared_len_inflation_never_overreads() {
    let cases: Vec<(String, Vec<u8>, usize)> = vec![
        (
            "short-slice-declared-max".to_string(),
            vec![b'x'; 8],
            usize::MAX,
        ),
        ("exact-declared".to_string(), vec![b'x'; 8], 8),
        ("one-above-slice".to_string(), vec![b'x'; 8], 9),
        ("zero-declared".to_string(), vec![b'x'; 8], 0),
        (
            "cap-declared".to_string(),
            vec![b'x'; MAX_GUEST_ERROR_MESSAGE_BYTES],
            MAX_GUEST_ERROR_MESSAGE_BYTES,
        ),
        (
            "cap-plus-one-declared".to_string(),
            vec![b'x'; MAX_GUEST_ERROR_MESSAGE_BYTES + 1],
            MAX_GUEST_ERROR_MESSAGE_BYTES + 1,
        ),
    ];
    for (name, bytes, declared) in cases {
        let input_len = bytes.len();
        let input_hex = hex_prefix(&bytes);
        let label = name.clone();
        let diag_hex = input_hex.clone();
        let case = move || {
            let FunctionError::User(message) = decode_guest_error(1, &bytes, declared) else {
                panic!("case '{label}': kind 1 must map to FunctionError::User");
            };
            assert!(
                message.len() <= MAX_GUEST_ERROR_MESSAGE_BYTES + TRUNCATION_SUFFIX,
                "case '{label}': message {} exceeds the cap; input = [{diag_hex}]",
                message.len()
            );
        };
        run_case(&name, input_len, &input_hex, case);
    }
}

/// Truncation marker appears exactly when `declared_len` exceeds the cap.
#[test]
fn decode_error_truncation_marker_is_exact() {
    let cap_bytes: Vec<u8> = vec![b'a'; MAX_GUEST_ERROR_MESSAGE_BYTES];
    let cap_hex = hex_prefix(&cap_bytes);
    let cap_diag = cap_hex.clone();
    let cap_len = cap_bytes.len();
    run_case("decode_error/marker-at-cap", cap_len, &cap_hex, move || {
        let FunctionError::User(message) =
            decode_guest_error(1, &cap_bytes, MAX_GUEST_ERROR_MESSAGE_BYTES)
        else {
            panic!("kind 1 must map to FunctionError::User; input = [{cap_diag}]");
        };
        assert!(
            !message.contains(" [truncated]"),
            "marker must not appear at the cap; input = [{cap_diag}]"
        );
    });
    let over_bytes: Vec<u8> = vec![b'a'; MAX_GUEST_ERROR_MESSAGE_BYTES + 1];
    let over_hex = hex_prefix(&over_bytes);
    let over_diag = over_hex.clone();
    let over_len = over_bytes.len();
    run_case(
        "decode_error/marker-over-cap",
        over_len,
        &over_hex,
        move || {
            let FunctionError::User(message) =
                decode_guest_error(1, &over_bytes, MAX_GUEST_ERROR_MESSAGE_BYTES + 1)
            else {
                panic!("kind 1 must map to FunctionError::User; input = [{over_diag}]");
            };
            assert!(
                message.ends_with(" [truncated]"),
                "marker must appear over the cap; input = [{over_diag}]"
            );
        },
    );
}

/// Mutation matrix over the real seed message; invalid UTF-8 and control
/// characters must degrade to U+FFFD, never panic.
#[test]
fn decode_error_mutations_stay_typed_and_bounded() {
    let seed = seed_error_message_bytes();
    let all = prefixes("decode_error", &seed)
        .into_iter()
        .chain(replacements("decode_error", &seed))
        .chain(random_strings("decode_error", 0x5EED_9A3B_11C7, 32, 96));
    for (name, bytes) in all {
        assert_user_outcome(name, bytes);
    }
}
