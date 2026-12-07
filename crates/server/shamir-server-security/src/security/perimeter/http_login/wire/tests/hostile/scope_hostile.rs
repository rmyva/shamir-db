//! Hostile canonical scope bytes against `TokenScope::from_scope_bytes`.
//!
//! The scope representation has no nested structure (flat length-prefixed
//! fields), so the depth property of the map/array reader does not apply here;
//! every structural mutation is caught by bounds checks or the canonical
//! re-encoding equality check (`scope.rs`).

use super::support::{
    arm_allocation_counting, assert_scope_refused, assert_scope_refused_ctx,
    collected_allocation_bytes, mutation_context, mutation_context_bytes, prefix_context, run_case,
    run_case_ctx, scope_layout, scope_seed, SCOPE_DATABASES, SCOPE_LABEL,
};
use crate::http_login::wire::TokenScope;
use shamir_connect::server::token::{TokenChannels, TokenMode};

/// Input byte values used for every-offset replacement cases.
const REPLACEMENTS: [u8; 4] = [0x00, 0x7f, 0x80, 0xff];

/// Accepted control: canonical encoder bytes round-trip to the typed values.
#[test]
fn scope_accepted_control_round_trips_canonical_encoder_bytes() {
    let seed = scope_seed();
    run_case("scope accepted control", &seed, || {
        let scope = TokenScope::from_scope_bytes(&seed).expect("accepted scope");
        assert_eq!(scope.label, SCOPE_LABEL);
        assert!(matches!(scope.mode, TokenMode::ReadOnly));
        assert!(matches!(scope.channels, TokenChannels::Rest));
        assert_eq!(scope.databases.as_deref(), Some(&SCOPE_DATABASES[..]));
        // Round-trip: the decoded scope re-encodes to exactly the seed bytes.
        assert_eq!(scope.encode_scope().expect("re-encode").as_slice(), &seed);
    });
}

/// Empty and every proper prefix of the canonical bytes is refused.
#[test]
fn scope_refuses_empty_and_every_proper_prefix() {
    let seed = scope_seed();
    for end in 0..seed.len() {
        let prefix = &seed[..end];
        let context = prefix_context("scope prefix", prefix, end);
        run_case_ctx("scope prefix", prefix, &context, || {
            assert_scope_refused_ctx(prefix, &context)
        });
    }
}

/// Byte replacements 00/7f/80/ff at every offset (skipping no-op replacements
/// of an existing equal byte): the canonical re-encoding equality check must
/// refuse every actual mutation.
#[test]
fn scope_refuses_every_byte_replacement() {
    let seed = scope_seed();
    for byte in REPLACEMENTS {
        for (offset, current) in seed.iter().enumerate() {
            // No-op mutation precaution: replacing a byte with itself leaves
            // the input unchanged (still valid), so the case is skipped.
            if *current == byte {
                continue;
            }
            let mut input = seed.clone();
            input[offset] = byte;
            let context = mutation_context("scope replacement", &input, offset, byte);
            run_case_ctx("scope replacement", &input, &context, || {
                assert_scope_refused_ctx(&input, &context);
            });
        }
    }
}

/// Rewritten length and count fields: u16::MAX label length, one-above and
/// one-below lengths, and database counts 0, 5, 0xfe and the 0xff sentinel.
#[test]
fn scope_refuses_rewritten_lengths_and_counts() {
    let seed = scope_seed();
    // Parse the real seed layout (u16 label length prefix) instead of deriving
    // field offsets from the fixture constants.
    let layout = scope_layout(&seed);
    // (name, input, affected offset, replacement bytes)
    let mut cases: Vec<(&str, Vec<u8>, usize, Vec<u8>)> = Vec::new();

    for header in [
        vec![0xff, 0xff], // u16::MAX label length
        vec![
            0x00,
            u8::try_from(SCOPE_LABEL.len() + 1).expect("label length"),
        ], // one above
        vec![
            0x00,
            u8::try_from(SCOPE_LABEL.len() - 1).expect("label length"),
        ], // one below
        vec![0x00, 0x00], // empty label
    ] {
        let mut input = seed.clone();
        input.splice(layout.label_len_at..layout.label_len_at + 2, header.clone());
        cases.push(("scope label length", input, layout.label_len_at, header));
    }
    for count in [0x00, 0x05, 0xfe, 0xff] {
        let mut input = seed.clone();
        input[layout.count_at] = count;
        cases.push(("scope database count", input, layout.count_at, vec![count]));
    }
    // Mode and channels each have exactly the documented encoding values.
    for byte in [0x02, 0xff] {
        let mut input = seed.clone();
        input[layout.mode_at] = byte;
        cases.push(("scope mode byte", input, layout.mode_at, vec![byte]));
    }
    for byte in [0x03, 0xff] {
        let mut input = seed.clone();
        input[layout.channels_at] = byte;
        cases.push(("scope channels byte", input, layout.channels_at, vec![byte]));
    }
    // Trailing bytes break the canonical equality check.
    for tail in [[0x00], [0xff]] {
        let mut input = seed.clone();
        input.extend_from_slice(&tail);
        cases.push(("scope trailing byte", input, seed.len(), tail.to_vec()));
    }
    // Database name length rewritten to u16::MAX inside the first name.
    let mut name_len = seed.clone();
    name_len[layout.first_name_len_at] = 0xff;
    name_len[layout.first_name_len_at + 1] = 0xff;
    cases.push((
        "scope name length u16 max",
        name_len,
        layout.first_name_len_at,
        vec![0xff, 0xff],
    ));
    // Non-UTF-8 label byte.
    let mut non_utf8 = seed.clone();
    non_utf8[layout.label_body_at] = 0xff;
    cases.push((
        "scope non-utf8 label",
        non_utf8,
        layout.label_body_at,
        vec![0xff],
    ));
    for (name, input, offset, bytes) in cases {
        let input = input.clone();
        let context = mutation_context_bytes(name, &input, offset, &bytes);
        run_case_ctx(name, &input, &context, || {
            assert_scope_refused_ctx(&input, &context)
        });
    }
}

/// The 512-byte scope cap (`scope.rs` length check) refuses a padded string,
/// and the counting allocator shows the cap is enforced before allocation work.
#[test]
fn scope_size_cap_enforced_before_allocation() {
    let seed = scope_seed();
    let mut oversized = seed.clone();
    oversized.resize(513, 0x61);
    run_case("scope oversized", &oversized, || {
        arm_allocation_counting();
        let verdict = TokenScope::from_scope_bytes(&oversized);
        let allocated = collected_allocation_bytes();
        assert!(
            matches!(verdict, Err(crate::http_login::wire::WireError::Invalid)),
            "oversized scope accepted"
        );
        assert_eq!(
            allocated, 0,
            "oversized scope allocated {allocated} bytes before refusing; \
             documented cap: TokenScope::from_scope_bytes 512-byte entry check \
             (scope.rs:57-59)"
        );
    });
}

/// Deterministic pseudo-random inputs are refused; the count is chosen to add
/// well under five seconds of test runtime.
#[test]
fn scope_refuses_deterministic_random_inputs() {
    let mut prng = super::support::Xorshift::new(0x2146_0003);
    for _ in 0..3_000_u64 {
        let length = 1 + prng.next_len(512);
        let input = prng.bytes(length);
        run_case("scope random", &input, || {
            assert_scope_refused(&input);
        });
    }
}
