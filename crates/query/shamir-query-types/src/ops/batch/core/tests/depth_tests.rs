//! Nested-depth boundary tests for untrusted bytes under an unknown key,
//! split out of `preflight_hostile_tests.rs` to keep every source file under
//! the repository 1000-line limit.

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

/// Nested-depth boundaries inside an unknown key. rmp-serde 1.3.1 source
/// (`rmp-serde-1.3.1/src/decode.rs`): every decode starts at the default
/// `max_depth = 1024` and decrements the remaining budget BEFORE entering
/// each nested map or array. The top-level map is itself ONE depth-consuming
/// map, so the envelope map plus `n` nested arrays in the `blob` value
/// consumes `1 + n` slots: `DEPTH_ACCEPTED` = 1022 decodes depth-only,
/// `DEPTH_FIRST_FAILING` = 1023 is refused by the typed decode with
/// `DepthLimitExceeded`, and `IGNORED_DEPTH` = 10000 is refused as well.
#[test]
fn q302_ignored_field_nested_depth_boundaries() {
    let accepted = depth_wire(DEPTH_ACCEPTED);
    // Named byte assertion: the fixture is the one-value map — a fixmap(1)
    // header (0x81) followed by the fixstr(4) key "blob". The nested-array
    // splice starts after that key, so this prefix is byte-identical across
    // all three depth cases.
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
    let boundary = depth_wire(DEPTH_FIRST_FAILING);
    let boundary_case = format!("q302_nested_depth/first_failing={DEPTH_FIRST_FAILING}");
    let deep = depth_wire(IGNORED_DEPTH);
    let deep_case = format!("q302_nested_depth/deep={IGNORED_DEPTH}");
    // Watched typed decode agreement on the boundary: the numeric codec
    // (wire_decode) classifies depth FIRST and deterministically
    // (codec/entry.rs mirrors the rmp-serde 1024-slot budget before any
    // recursion), so the 1023-array boundary frame refuses with the typed
    // DepthLimitExceeded before the StrictIds identifier check can run.
    let typed = watched(&format!("{boundary_case}/typed"), &boundary, decode_typed);
    assert!(
        matches!(&typed, Err(RmpError::DepthLimitExceeded)),
        "typed numeric decode must refuse the boundary frame with the typed \
         DepthLimitExceeded, got {typed:?}: {}",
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
