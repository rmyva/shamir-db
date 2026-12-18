//! Nested-depth boundary tests for the untrusted-bytes preflight
//! `validate_request_alias_caps`: nesting inside an unknown key the
//! preflight skips with `IgnoredAny` (wire_preflight.rs:44-46), split out of
//! `preflight_hostile_tests.rs` to keep every source file under the
//! repository 1000-line limit. Behavior is unchanged.

use rmp_serde::decode::Error as RmpError;

use super::preflight_harness::{decode_typed, depth_wire, diag, watched};

/// Deep-nesting depth far beyond rmp-serde's default 1024-frame limit.
const IGNORED_DEPTH: u32 = 10_000;

/// Largest nesting level ACCEPTED. rmp-serde 1.3.1 (registry source
/// `rmp-serde-1.3.1/src/decode.rs`): every decode starts at the default
/// `max_depth = 1024` (`Deserializer::new`, decode.rs:203-215, mirrored in
/// the ReadReader-backed accessors at decode.rs:286-295) and `depth_count!`
/// (decode.rs:51-61) decrements the remaining budget BEFORE entering each
/// nested map or array, returning `Error::DepthLimitExceeded` the moment the
/// budget reaches zero; map/seq accessors call it at decode.rs:558-590. The
/// top-level request map is itself ONE depth-consuming map, so the top-level
/// map plus `n` nested arrays inside the skipped `blob` value consumes
/// `1 + n` slots: `1 + 1022 = 1023 <= 1024` is accepted, while the 1023rd
/// nested array would take the last slot to zero.
const DEPTH_ACCEPTED: u32 = 1022;

/// FIRST failing nesting level: the top-level map (1 slot) plus 1023 nested
/// arrays hits exactly the 1024-slot budget (`1 + 1023 = 1024`), so the
/// 1023rd array decrements the budget to zero and `depth_count!` returns
/// `DepthLimitExceeded` (decode.rs:51-61).
const DEPTH_FIRST_FAILING: u32 = 1023;

/// Shallow `blob`-map decode helper: the accepted-depth fixture is produced
/// by the NAMED serializer (`rmp_serde::to_vec_named` in `depth_wire`) as a
/// string-keyed one-value map `{"blob": nested arrays}` with no `op`
/// discriminator, so it is NOT a valid `DbRequest`. Decode it depth-only via
/// `serde::de::IgnoredAny` (same rmp-serde depth accounting applies).
fn decode_ignored(bytes: &[u8]) -> Result<serde::de::IgnoredAny, RmpError> {
    rmp_serde::from_slice(bytes)
}

/// Unwrap any refused typed-decode verdict, failing with full diagnostics on
/// acceptance (local to this module; mirrors the helper in
/// `preflight_hostile_tests`).
fn refused<T>(case: &str, bytes: &[u8], verdict: Result<T, RmpError>) -> RmpError {
    match verdict {
        Ok(_) => panic!(
            "expected a typed refusal, got Ok: {}",
            diag(case, None, None, bytes)
        ),
        Err(err) => err,
    }
}

/// Nested-depth boundaries inside an unknown key the preflight skips with
/// `IgnoredAny` (wire_preflight.rs:44-46). rmp-serde 1.3.1 source
/// (`rmp-serde-1.3.1/src/decode.rs`): every decode starts at the default
/// `max_depth = 1024` (`Deserializer::new`, decode.rs:203-215; the
/// ReadReader-backed accessors mirror it at decode.rs:286-295) and
/// `depth_count!` (decode.rs:51-61) decrements the remaining budget BEFORE
/// entering each nested map or array (map/seq accessors at decode.rs:558-590),
/// returning `Error::DepthLimitExceeded` when the budget reaches zero. The
/// top-level request map is itself ONE depth-consuming map, so the envelope
/// map plus `n` nested arrays in the skipped `blob` value consumes `1 + n`
/// slots. Three named cases, each decode under `watched`:
/// `DEPTH_ACCEPTED` = 1022 accepted (`1 + 1022 = 1023 <= 1024`),
/// `DEPTH_FIRST_FAILING` = 1023 — the exact first failing boundary,
/// asserted SPECIFICALLY `RmpError::DepthLimitExceeded` — and
/// `IGNORED_DEPTH` = 10000, the same specific error.
#[test]
fn q302_ignored_field_nested_depth_boundaries() {
    // 1022 nested arrays: accepted by the preflight (the top-level map plus
    // 1022 arrays stays within the 1024-slot budget).
    let accepted = depth_wire(DEPTH_ACCEPTED);
    // Named byte assertion: the fixture is the NAMED one-value map — a
    // fixmap(1) header (0x81) followed by the fixstr(4) key "blob"
    // (0xa4 'b' 'l' 'o' 'b') — exactly the shape the string-key walker in
    // `validate_request_alias_caps` and `decode_ignored` both accept. The
    // nested-array splice starts after that named key, so this prefix is
    // byte-identical across all three depth cases.
    let named_prefix: &[u8] = &[0x81, 0xa4, b'b', b'l', b'o', b'b'];
    assert!(
        accepted.starts_with(named_prefix),
        "the depth fixture must be the named {{\"blob\": ...}} map, got prefix \
         {:x?}: {}",
        accepted.get(..named_prefix.len()).unwrap_or(&accepted),
        diag(
            &format!("{DEPTH_ACCEPTED}-fixture-prefix"),
            None,
            None,
            &accepted
        ),
    );
    let accepted_case = format!("q302_nested_depth/accepted={DEPTH_ACCEPTED}");
    assert!(
        watched(&accepted_case, &accepted, |bytes| {
            crate::validate_request_alias_caps(bytes)
        })
        .is_ok(),
        "{DEPTH_ACCEPTED} nested arrays must stay within the 1024-slot depth budget: {}",
        diag(&accepted_case, None, None, &accepted),
    );
    // Depth-only decode control: the fixture is a named-serializer shallow
    // map `{"blob": nested arrays}` without the `op` discriminator, so typed
    // `DbRequest` decode would (correctly) fail for a missing request shape
    // even under the depth bound. Assert depth alone via `IgnoredAny`.
    let accepted_depth_only = watched(
        &format!("{accepted_case}/depth_only"),
        &accepted,
        decode_ignored,
    );
    assert!(
        accepted_depth_only.is_ok(),
        "the accepted {DEPTH_ACCEPTED}-array case must decode within the depth \
         budget (IgnoredAny), got {accepted_depth_only:?}: {}",
        diag(&accepted_case, None, None, &accepted),
    );
    // 1023 nested arrays: the exact first failing boundary. The typed decode
    // (watched) is asserted with the SAME specific error.
    let boundary = depth_wire(DEPTH_FIRST_FAILING);
    let boundary_case = format!("q302_nested_depth/first_failing={DEPTH_FIRST_FAILING}");
    let err = refused(
        &boundary_case,
        &boundary,
        watched(&boundary_case, &boundary, |bytes| {
            crate::validate_request_alias_caps(bytes)
        }),
    );
    assert!(
        matches!(err, RmpError::DepthLimitExceeded),
        "the {DEPTH_FIRST_FAILING}-array boundary must hit rmp-serde's typed \
         DepthLimitExceeded exactly, got {err:?}: {}",
        diag(&boundary_case, None, None, &boundary),
    );
    // 10000 nested arrays: far beyond the budget, same specific error.
    let deep = depth_wire(IGNORED_DEPTH);
    let deep_case = format!("q302_nested_depth/deep={IGNORED_DEPTH}");
    let err = refused(
        &deep_case,
        &deep,
        watched(&deep_case, &deep, |bytes| {
            crate::validate_request_alias_caps(bytes)
        }),
    );
    assert!(
        matches!(err, RmpError::DepthLimitExceeded),
        "deep nesting inside a skipped field must hit rmp-serde's typed \
         DepthLimitExceeded, got {err:?}: {}",
        diag(&deep_case, None, None, &deep),
    );
    // Watched typed decode agreement on the boundary: the named grammar is
    // retired (request_decode.rs), so the strict NUMERIC decoder refuses the
    // named frame outright with the fixed unsigned-identifier diagnostic
    // (StrictIds rejects the fixstr root key before any value descent).
    let typed = watched(&format!("{boundary_case}/typed"), &boundary, decode_typed);
    assert!(
        matches!(
            &typed,
            Err(RmpError::Syntax(msg)) if msg.contains("unsigned MessagePack integer")
        ),
        "typed numeric decode must refuse the retired named frame with the \
         unsigned-identifier diagnostic, got {typed:?}: {}",
        diag(&boundary_case, None, None, &boundary),
    );
    // Named watched typed decode refusal on the 10,000-depth case too. Both
    // numeric-decoder refusal classes are valid here: the depth pre-scan in
    // `wire_decode` (entry.rs) mirrors rmp-serde's 1024-slot budget and
    // refuses with `DepthLimitExceeded` before recursion, and otherwise the
    // StrictIds identifier check refuses the named frame outright.
    let deep_typed = watched(&format!("{deep_case}/typed"), &deep, decode_typed);
    assert!(
        match &deep_typed {
            Err(RmpError::DepthLimitExceeded) => true,
            Err(RmpError::Syntax(msg)) => msg.contains("unsigned MessagePack integer"),
            _ => false,
        },
        "typed numeric decode must refuse the retired named {IGNORED_DEPTH}-array \
         frame (depth pre-scan or unsigned-identifier diagnostic), got {deep_typed:?}: {}",
        diag(&deep_case, None, None, &deep),
    );
}
