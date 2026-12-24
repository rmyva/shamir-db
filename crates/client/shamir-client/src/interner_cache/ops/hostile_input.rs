//! Hostile-input tests for the id-keyed row de-interner `try_deintern_map`
//! (`interner_cache/ops.rs`) — the pure decoder half (no client, no I/O).
//!
//! Every seed is PRODUCER-encoded through the current raw storage contract
//! (`shamir_types::codecs::interned::query_value_to_storage_bytes` over a
//! seeded [`FieldMap`]); hostile
//! cases are deterministic prefix truncations, a deterministic byte
//! replacement matrix and one deep-nesting probe against the decoder's
//! depth-128 / exact-consumption / completeness guards. Oracles: the
//! accepted seed control round-trips exactly; every refused case must
//! yield a typed `ClientError::Protocol` refusal (or a changed decoded
//! value for replacements); the [`FieldMap`] state must be bit-identical
//! after every refusal.
//!
//! Watchdog caveat: each hostile case runs on a worker thread bounded by a
//! 30 s channel wait; a synchronous CPU loop cannot be preempted, so the
//! watchdog only stops *reporting*, never the work itself.

use std::fmt::Write as _;
use std::sync::mpsc;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use shamir_types::codecs::interned::query_value_to_storage_bytes;
use shamir_types::core::interner::InternerKey;
use shamir_types::mpack;
use shamir_types::types::value::QueryValue;

use super::try_deintern_map;
use crate::error::ClientError;
use crate::interner_cache::FieldMap;

/// Producer-side raw storage encoding of `value` with map keys interned
/// through `fields` — the same contract the smart write path uses
/// (`InsertOp.records_idmsgpack`), replacing the retired crate-local
/// `encode_record_idmsgpack` helper.
fn encode_seed(value: &QueryValue, fields: &FieldMap) -> Vec<u8> {
    query_value_to_storage_bytes(value, &|name| {
        fields
            .id_of(name)
            .map(InternerKey::new)
            .ok_or_else(|| shamir_types::codecs::CodecError::Encode("unexpected key".into()))
    })
    .expect("producer encode")
    .to_vec()
}

fn hex(bytes: &[u8]) -> String {
    let mut text = String::new();
    for byte in bytes.iter().take(128) {
        let _ = write!(text, "{byte:02x}");
    }
    if bytes.len() > 128 {
        text.push_str("...");
    }
    text
}

/// Runs `check` on a worker thread bounded by a 30 s watchdog. On expiry the
/// worker is abandoned (not killed): synchronous code cannot be preempted.
fn watched<T: Send + 'static>(
    case: &str,
    input: &[u8],
    check: impl FnOnce() -> T + Send + 'static,
) -> T {
    let owned = input.to_vec();
    let name = case.to_owned();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(check());
    });
    match rx.recv_timeout(Duration::from_secs(30)) {
        Ok(value) => value,
        Err(_) => panic!("watchdog expired case={name} input={}", hex(&owned)),
    }
}

/// The seeded producer: field map `alpha=1, beta=2, gamma=3` and one nested
/// literal record `{"alpha": 1, "beta": {"gamma": 2}}`.
fn seed() -> (Arc<FieldMap>, QueryValue, Vec<u8>) {
    let fields = Arc::new(FieldMap::new());
    fields.insert_entry("alpha", 1);
    fields.insert_entry("beta", 2);
    fields.insert_entry("gamma", 3);
    let value = mpack!({ "alpha": 1, "beta": { "gamma": 2 } });
    let bytes = encode_seed(&value, &fields);
    (fields, value, bytes)
}

/// Snapshot of the observable [`FieldMap`] state used for the
/// state-after-refusal assertions.
fn field_map_state(
    fields: &FieldMap,
) -> (
    u64,
    u64,
    usize,
    Option<String>,
    Option<String>,
    Option<String>,
) {
    (
        fields.epoch(),
        fields.observed_epoch(),
        fields.len(),
        fields.name_of(1),
        fields.name_of(2),
        fields.name_of(3),
    )
}

#[test]
fn accepted_seed_control_round_trips() {
    let (fields, value, bytes) = seed();
    let owned_fields = Arc::clone(&fields);
    // Owned copies for the spawned closure: `watched` takes `&bytes` for
    // its watchdog diagnostics while the closure must own its inputs
    // (`Send + 'static` thread spawn).
    let closure_bytes = bytes.clone();
    let decoded = watched("seed_control", &bytes, move || {
        try_deintern_map(&closure_bytes, &owned_fields)
    });
    let decoded = decoded
        .expect("seed control must decode")
        .expect("seed control resolves against the seeded map");
    assert_eq!(decoded, value, "producer round-trip must be exact");
    // Observable epoch state after the accepted decode.
    assert_eq!(fields.observed_epoch(), 3, "highest seeded id");
    assert_eq!(fields.name_of(2).as_deref(), Some("beta"));
}

#[test]
fn every_prefix_truncation_is_typed_refusal() {
    let (fields, _value, bytes) = seed();
    let len = bytes.len();
    for cut in 0..len {
        let case = format!("prefix_{cut}_of_{len}");
        let truncated = bytes[..cut].to_vec();
        let owned_fields = Arc::clone(&fields);
        // Clone the case input into the closure: `watched` still borrows
        // `truncated` for its watchdog diagnostics.
        let closure_bytes = truncated.clone();
        let result = watched(&case, &truncated, move || {
            try_deintern_map(&closure_bytes, &owned_fields)
        });
        match result {
            Err(ClientError::Protocol(message)) => {
                assert!(
                    message.contains("malformed id-keyed row"),
                    "case={case} unexpected diagnostic: {message}"
                );
            }
            Err(other) => panic!("case={case} non-Protocol refusal {other}"),
            Ok(row) => panic!(
                "case={case} truncated seed input={} decoded to {row:?}",
                hex(&truncated)
            ),
        }
    }
}

/// The replacement bytes exercised at EVERY seed offset (skipping
/// replacements that leave the byte unchanged).
const REPLACEMENTS: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];

/// Deterministic replacement cases: every one of [`REPLACEMENTS`] at every
/// actual seed offset, skipping identity replacements. Yields
/// `(case, offset, replacement, mutated_bytes)`.
fn replacement_cases(bytes: &[u8]) -> Vec<(String, usize, u8, Vec<u8>)> {
    let mut cases = Vec::new();
    for (offset, original) in bytes.iter().enumerate() {
        for byte in REPLACEMENTS {
            if *original == byte {
                continue; // unchanged replacement carries no hostile information
            }
            let mut mutated = bytes.to_vec();
            mutated[offset] = byte;
            let case = format!("replace_{offset:02x}_with_{byte:02x}");
            cases.push((case, offset, byte, mutated));
        }
    }
    cases
}

#[test]
fn byte_replacement_matrix_only_refuses_or_changes_value() {
    let (fields, value, bytes) = seed();
    for (case, offset, replacement, mutated) in replacement_cases(&bytes) {
        let owned_fields = Arc::clone(&fields);
        // Clone the case input into the closure: `watched` still borrows
        // `mutated` for its watchdog diagnostics.
        let closure_bytes = mutated.clone();
        let result = watched(&case, &mutated, move || {
            try_deintern_map(&closure_bytes, &owned_fields)
        });
        let input = hex(&mutated);
        match result {
            // Typed refusal.
            Err(ClientError::Protocol(_)) => {}
            Err(other) => panic!(
                "case={case} offset={offset} replacement={replacement:#04x} \
                 input={input} non-Protocol refusal {other}"
            ),
            // Documented unknown-id outcome: a mutation that yields a
            // well-formed row with ids absent from the seeded map.
            Ok(None) => {}
            Ok(Some(decoded)) => assert_ne!(
                decoded, value,
                "case={case} offset={offset} replacement={replacement:#04x} \
                 input={input} mutation decoded to the ORIGINAL row"
            ),
        }
    }
}

#[test]
fn field_map_state_is_unchanged_after_refusals() {
    let (fields, value, bytes) = seed();
    let before = field_map_state(&fields);
    let len = bytes.len();
    for cut in 0..len {
        let case = format!("state_probe_prefix_{cut}_of_{len}");
        let mutated = bytes[..cut].to_vec();
        let owned_fields = Arc::clone(&fields);
        // Fresh OWNED copies per iteration (control bytes, mutated bytes
        // and the expected seed value): the closure is a `FnOnce` moved
        // onto a spawned thread, so captured values cannot be reused
        // across iterations, and `watched` still borrows `mutated` for
        // its diagnostics. Control AND refusal run on the SAME FieldMap
        // instance inside the closure; no decode result is discarded.
        let closure_control = bytes.clone();
        let closure_mutated = mutated.clone();
        let expected = value.clone();
        watched(&case.clone(), &mutated, move || {
            let decoded = try_deintern_map(&closure_control, &owned_fields)
                .expect("valid control must decode")
                .expect("valid control must resolve against the seeded map");
            assert_eq!(decoded, expected, "valid control must equal the seed");
            match try_deintern_map(&closure_mutated, &owned_fields) {
                Err(ClientError::Protocol(_)) => {}
                other => panic!(
                    "case={case} truncated prefix must yield a typed Protocol \
                     refusal, got {other:?}"
                ),
            }
        });
    }
    let after = field_map_state(&fields);
    assert_eq!(before, after, "refused rows must not touch FieldMap state");
}

#[test]
fn unknown_field_id_resolves_to_none_not_error() {
    let (_fields, _value, bytes) = seed();
    let empty = Arc::new(FieldMap::new());
    let owned = Arc::clone(&empty);
    let closure_bytes = bytes.clone();
    let result = watched("unknown_id", &bytes, move || {
        try_deintern_map(&closure_bytes, &owned)
    });
    assert!(
        matches!(result, Ok(None)),
        "a well-formed row with unknown ids must be Ok(None) (refresh needed)"
    );
    // State: the EMPTY map must still be empty and at epoch 0.
    assert_eq!(field_map_state(&empty), (0, 0, 0, None, None, None));
}

#[test]
fn nesting_beyond_decoder_depth_limit_is_typed_refusal() {
    let fields = Arc::new(FieldMap::new());
    fields.insert_entry("leaf", 1);
    // Producer-built deeply nested map (depth 140 > the decoder's 128).
    // The variable value travels in the `@expr` escape position — the
    // macro's object arm otherwise only accepts literals / single tokens.
    let mut value = mpack!({ "leaf": 1 });
    for _ in 0..139 {
        value = mpack!({ "leaf": @value });
    }
    let bytes = encode_seed(&value, &fields);
    let owned_fields = Arc::clone(&fields);
    let closure_bytes = bytes.clone();
    let result = watched("depth_140", &bytes, move || {
        try_deintern_map(&closure_bytes, &owned_fields)
    });
    match result {
        Err(ClientError::Protocol(_)) => {}
        Err(other) => panic!("non-Protocol refusal for over-deep row: {other}"),
        Ok(row) => panic!("depth-140 row decoded: {:?}", row.is_some()),
    }
}

#[test]
fn nested_seed_within_depth_limit_still_decodes() {
    let fields = Arc::new(FieldMap::new());
    fields.insert_entry("leaf", 1);
    let mut value = mpack!({ "leaf": 1 });
    for _ in 0..100 {
        value = mpack!({ "leaf": @value });
    }
    let bytes = encode_seed(&value, &fields);
    let owned_fields = Arc::clone(&fields);
    let closure_bytes = bytes.clone();
    let result = watched("depth_100", &bytes, move || {
        try_deintern_map(&closure_bytes, &owned_fields)
    });
    let decoded = result
        .expect("depth-100 row must decode")
        .expect("resolvable");
    assert_eq!(decoded, value, "nested round-trip must be exact");
}
