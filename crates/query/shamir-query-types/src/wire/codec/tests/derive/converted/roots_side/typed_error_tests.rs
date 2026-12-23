//! Shared `typed_error_contract` applied to both root dispatch enums
//! (task #221 ROUND 6.3(d)).
//!
//! Both [`DbRequest`] and [`DbResponse`] have a unit variant at id 0
//! (`Ping` / `Pong`) and a payload variant at id 1
//! (`WaitForVisibility` / `VisibilityObserved`), so every case in the
//! shared contract's [`typed_error_contract::CASES`] applies unchanged
//! to both roots.
//!
//! Unlike [`typed_error_contract::assert_cases`] (which panics at the
//! first mismatch), this file loops through EVERY case for BOTH root
//! types, accumulates all errors into one vector, and asserts once at
//! the end, accumulating a [`Failure`] (rather than panicking) for each
//! mismatched `wire_decode` result.

use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::wire_decode;
use crate::wire::{DbRequest, DbResponse};

/// One collected failure, rendered eagerly so the final assertion can
/// print a full diagnostic instead of only the first bad case.
struct Failure {
    root: &'static str,
    bytes_hex: String,
    error_debug: String,
    expected: Expected,
}

impl Failure {
    fn new<E: std::fmt::Debug>(
        root: &'static str,
        bytes: &[u8],
        error: &E,
        expected: Expected,
    ) -> Self {
        Self {
            root,
            bytes_hex: bytes
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<Vec<_>>()
                .join(" "),
            error_debug: format!("{error:?}"),
            expected,
        }
    }
}

/// Runs every shared contract case against `T`, returning one
/// [`Failure`] per mismatch (decode-unwrappable inputs are guaranteed
/// by the contract itself to fail).
fn run_cases<T: serde::de::DeserializeOwned + std::fmt::Debug>(
    root: &'static str,
    failures: &mut Vec<Failure>,
) {
    for &(bytes, expected) in typed_error_contract::CASES {
        match wire_decode::<T>(bytes) {
            Ok(value) => failures.push(Failure {
                root,
                bytes_hex: bytes
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<Vec<_>>()
                    .join(" "),
                error_debug: format!("unexpectedly decoded to {value:?}"),
                expected,
            }),
            Err(error) => {
                if !typed_error_contract::matches(&error, expected) {
                    failures.push(Failure::new(root, bytes, &error, expected));
                }
            }
        }
    }
}

#[test]
fn both_roots_follow_the_shared_typed_error_contract() {
    let mut failures = Vec::new();

    // Loop through EVERY case for BOTH root types before asserting.
    run_cases::<DbRequest>("DbRequest", &mut failures);
    run_cases::<DbResponse>("DbResponse", &mut failures);

    // Accumulate all errors into one vector and assert once at the end.
    assert!(
        failures.is_empty(),
        "{} typed-error contract failure(s):\n{}",
        failures.len(),
        failures
            .iter()
            .map(|f| format!(
                "{}: bytes [{}] decoded error {:?}, expected {:?}",
                f.root, f.bytes_hex, f.error_debug, f.expected
            ))
            .collect::<Vec<_>>()
            .join("\n")
    );
}
