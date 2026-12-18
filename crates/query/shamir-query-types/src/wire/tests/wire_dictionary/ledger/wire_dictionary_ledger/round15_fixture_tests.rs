//! Round-15 fixtures: codec-call evidence must recognize `wire_encode` /
//! `wire_decode` call-sites (and the tracked type identifier) when they occur
//! ONLY inside nested macro token groups (`assert_eq!`, `assert!(matches!)`,
//! `vec![...]` initializers, qualified / turbofish forms, nested
//! `PhantomData<fn() -> Mood>` angles, `impl Trait + use<>` precise capture),
//! while string literals, comments, `.` method calls, `fn` definitions and
//! `use` imports keep counting for nothing. Every case goes through the SAME
//! shared `validate_codec_call_evidence` production function, reached here
//! through the plain-unit-enum evidence gate (or, for the A5 struct fixture,
//! the plain-struct evidence gate), and every rejection asserts the exact
//! complete production message emitted at
//! `core/named_only/codec_evidence.rs:408-410`.
//!
//! Every fixture source below is a complete, self-contained, parseable Rust
//! file written as one literal raw string — no fragment substitution and no
//! source building by concatenation or interpolation.

use crate::wire::tests::wire_dictionary::ledger::wire_dictionary_ledger::validate_plain_struct_drift_proof_evidence;
use crate::wire::tests::wire_dictionary::ledger::wire_dictionary_ledger::validate_plain_unit_enum_drift_proof_evidence;
use crate::wire::tests::wire_dictionary::scan::wire_dictionary_scan_typegraph::SourceImplKind;

/// Aggregate every independent fixture outcome into one message: a failure is
/// only a recorded `String`, never an early panic.
fn record(failures: &mut Vec<String>, label: &str, outcome: &Result<(), String>) {
    if let Err(error) = outcome {
        failures.push(format!("{label}: {error}"));
    }
}

fn record_rejection(
    failures: &mut Vec<String>,
    label: &str,
    outcome: Result<(), String>,
    expected: &str,
) {
    match outcome {
        Ok(_) => failures.push(format!("{label}: unexpectedly accepted")),
        Err(error) => {
            if error != expected {
                failures.push(format!(
                    "{label}: error {error:?} is not exactly {expected:?}"
                ));
            }
        }
    }
}

/// The gates are exercised end-to-end with these fixed coordinates, so the
/// production rejection string is constant.
const NAME: &str = "Mood";
const TEST_PATH: &str = "wire/tests/wire_dictionary/round15_codec_macro_evidence.rs";

/// Exact production string, emitted in
/// `core/named_only/codec_evidence.rs::validate_codec_call_evidence`
/// (lines 408-410 — confirmed against the current file before these edits):
/// `format!("{label} drift proof {name} at {test_path} must reference the
/// type \`{name}\` as a Rust identifier and contain real wire_encode and
/// wire_decode call-sites; comments, string literals, and \`use\` imports do
/// not count")` with `label = "plain-unit-enum"`.
const REJECTION: &str = "plain-unit-enum drift proof Mood at wire/tests/wire_dictionary/round15_codec_macro_evidence.rs must reference the type `Mood` as a Rust identifier and contain real wire_encode and wire_decode call-sites; comments, string literals, and `use` imports do not count";

/// Route one fixture source through the requested evidence gate. Enum gates
/// carry the `Mood` coordinates; the struct gate carries the
/// `TransactionInfo` coordinates with snapshot kind `struct`,
/// `SourceImplKind::PlainDerived` and a minimal parseable derived-struct
/// source (the `PlainDerived` arm of the struct gate does not inspect the
/// source text, so a reduced declaration suffices).
fn evidence(name: &str, gate_kind: &str, text: &str) -> Result<(), String> {
    match gate_kind {
        "struct" => validate_plain_struct_drift_proof_evidence(
            name,
            TEST_PATH,
            "struct",
            SourceImplKind::PlainDerived,
            true,
            Some(text),
            Some(minimal_transaction_info_source()),
        ),
        _ => validate_plain_unit_enum_drift_proof_evidence(
            name,
            TEST_PATH,
            "enum",
            SourceImplKind::PlainDerived,
            true,
            Some(text),
        ),
    }
}

/// Minimal parseable plain-derived `TransactionInfo` definition used as the
/// pinned source argument of the A5 struct gate.
fn minimal_transaction_info_source() -> &'static str {
    r#"
#[derive(serde::Serialize, serde::Deserialize)]
struct TransactionInfo {
    tx_id: u64,
    status: String,
    reason: Option<String>,
    abort_code: Option<String>,
    error: Option<String>,
    snapshot_version: Option<u64>,
    commit_version: Option<u64>,
    materialized: bool,
    visibility: Option<String>,
}
"#
}

/// (A1) Both codec calls occur ONLY inside one `assert_eq!` invocation.
/// Requested identifier `Mood` in its own source: the item declaration
/// `enum Mood { A, B }`.
fn accept_assert_eq_only() -> &'static str {
    r#"
#[derive(serde::Serialize, serde::Deserialize)]
enum Mood { A, B }

#[test]
fn round_trips_through_assert_eq() {
    let mood = Mood::A;
    assert_eq!(
        wire_encode(&mood).unwrap(),
        wire_decode::<Mood>(&wire_encode(&mood).unwrap()).unwrap()
    );
}
"#
}

/// (A2) Both codec calls occur ONLY inside nested
/// `assert!(matches!(...))` invocations.
/// Requested identifier `Mood` in its own source: the item declaration
/// `enum Mood { A, B }`.
fn accept_assert_matches_nested() -> &'static str {
    r#"
#[derive(serde::Serialize, serde::Deserialize)]
enum Mood { A, B }

#[test]
fn checked_through_matches() {
    let mood = Mood::B;
    let bytes = vec![0_u8];
    assert!(matches!(wire_decode::<Mood>(&bytes).is_ok(), true));
    assert!(matches!(wire_encode(&mood).is_ok(), true));
}
"#
}

/// (A3) Codec calls occur ONLY inside a `let` initializer macro
/// (`vec![wire_encode(&v).unwrap()]`).
/// Requested identifier `Mood` in its own source: the item declaration
/// `enum Mood { A }`.
fn accept_let_initializer_macro() -> &'static str {
    r#"
#[derive(serde::Serialize, serde::Deserialize)]
enum Mood { A }

#[test]
fn collected_through_vec_macro() {
    let mood = Mood::A;
    let frames = vec![wire_encode(&mood).unwrap()];
    assert_eq!(frames.len(), 1);
    let decoded = vec![wire_decode::<Mood>(&frames[0]).unwrap()];
    assert_eq!(decoded.len(), 1);
}
"#
}

/// (A4) Qualified (`wire::wire_encode(...)`) and turbofish
/// (`wire_decode::<Mood>(...)`) call forms inside macros.
/// Requested identifier `Mood` in its own source: the item declaration
/// `enum Mood { A }`.
fn accept_qualified_and_turbofish_in_macros() -> &'static str {
    r#"
enum Mood { A }

mod wire {
    pub fn wire_encode<T>(value: &T) -> Result<Vec<u8>, ()> {
        let _ = value;
        Ok(Vec::new())
    }

    pub fn wire_decode<T>(_bytes: &[u8]) -> Result<T, ()> {
        Err(())
    }
}

#[test]
fn qualified_and_turbofish_forms() {
    let mood = Mood::A;
    assert_eq!(wire::wire_encode(&mood).unwrap().len(), 0);
    assert_eq!(wire_decode::<Mood>(&[]).is_err(), true);
}
"#
}

/// (A5) A reduced, faithful, complete copy of the real
/// `transaction_info_tests.rs` shape (its imports, a const byte table, one
/// `#[test]`) whose codec calls appear ONLY inside the two specified
/// `assert_eq!` invocations, with exactly the call forms
/// `wire_encode(&value)` and `wire_decode::<TransactionInfo>(...)`.
/// Requested identifier `TransactionInfo` in its own source: the imported
/// item `use crate::batch::{TransactionInfo, ...}` (path segment inside the
/// use tree) and the turbofish type argument `wire_decode::<TransactionInfo>`
/// plus the struct-literal path `TransactionInfo { ... }`. The `use` import
/// itself never counts as type evidence, so the turbofish and the literal
/// are the identifier tokens that satisfy the requirement; the pinned source
/// argument carries the `struct TransactionInfo { ... }` declaration.
fn accept_transaction_info_full_source() -> &'static str {
    r#"
use crate::batch::{TransactionInfo, VisibilityPendingReason, VisibilityState};
use crate::wire::codec::{is_wire_mode, wire_decode, wire_encode, StrictIdsError};

const POPULATED_NUMERIC: &[u8] = &[
    0x88, 0x00, 0x07, 0x01, 0xa7, b'a', b'b', b'o', b'r', b't', b'e', b'd', 0x02, 0xa5, b'w', b'h',
    b'y', b'-', b'2', 0x03, 0xa6, b'c', b'o', b'd', b'e', b'-', b'3', 0x04, 0xa5, b'e', b'r', b'r',
    b'-', b'4', 0x05, 0x05, 0x06, 0x06, 0x07, 0xc2,
];

#[test]
fn transaction_info_wire_round_trip() {
    let value = TransactionInfo {
        tx_id: 7,
        status: crate::batch::TransactionStatus::Aborted,
        reason: Some("why-2".into()),
        abort_code: Some("code-3".into()),
        error: Some("err-4".into()),
        snapshot_version: Some(5),
        commit_version: Some(6),
        materialized: false,
        visibility: None,
    };
    assert_eq!(wire_encode(&value).unwrap(), POPULATED_NUMERIC);
    assert_eq!(wire_decode::<TransactionInfo>(POPULATED_NUMERIC).unwrap(), value);
}
"#
}

/// (A6) A macro-only enum proof: the unit enum's codec calls appear ONLY
/// inside macros, and it is accepted through the same shared evidence
/// function reached by the plain-unit-enum gate.
/// Requested identifier `Mood` in its own source: the item declaration
/// `enum Mood { A, B }`.
fn accept_macro_only_enum_proof() -> &'static str {
    r#"
#[derive(serde::Serialize, serde::Deserialize)]
enum Mood { A, B }

#[test]
fn macro_only_enum_proof() {
    assert!(matches!(wire_encode(&Mood::A).is_ok(), true));
    assert!(matches!(wire_decode::<Mood>(&[0_u8]).is_err(), true));
}
"#
}

/// (A7) A nested turbofish whose angle tokens contain a `fn() -> Mood`
/// return-type arrow: the joint `-` immediately followed by `>` is consumed
/// as one arrow token without closing the angle scan, so the `Mood` inside
/// `PhantomData<fn() -> Mood>` still counts as the requested identifier and
/// the outer turbofish call is counted.
/// Requested identifier `Mood` in its own source: the item declaration
/// `enum Mood { A }` and the nested type argument `fn() -> Mood`.
fn accept_nested_arrow_in_turbofish() -> &'static str {
    r#"
use std::marker::PhantomData;

#[derive(serde::Serialize, serde::Deserialize)]
enum Mood { A }

#[test]
fn nested_arrow_turbofish() {
    let bytes = vec![0_u8];
    assert_eq!(
        wire_decode::<PhantomData<fn() -> Mood>>(&bytes).is_err(),
        true
    );
    assert_eq!(wire_encode(&Mood::A).is_ok(), true);
}
"#
}

/// (A8) `impl Trait + use<>` precise-capture syntax INSIDE a macro_rules
/// transcriber's captured token stream: the fixture emits `impl Trait + use<>`
/// through a forwarding `opaque!` invocation, and BOTH codec calls sit in that
/// SAME outer invocation's token stream, immediately after the `use<>` and
/// before any `;`. A naïve `use`-until-semicolon scanner — which resets its
/// suppression at the `macro_rules!` declaration's closing semicolon and then
/// treats `use` as active until the next `;` — would therefore suppress both
/// calls and reject; item-position-aware behavior recognizes that this `use`
/// is not at an item start and accepts. The full source stays a complete,
/// parseable Rust literal and the enum gate identifier `Mood` is carried by
/// the item declaration `enum Mood { A }`.
fn accept_precise_capture_use_not_an_import() -> &'static str {
    r#"
macro_rules! opaque {
    ($($tokens:tt)*) => { () };
}

#[derive(serde::Serialize, serde::Deserialize)]
enum Mood { A }

#[test]
fn precise_capture_use_in_macro_stream_does_not_suppress_calls() {
    opaque! {
        impl Trait + use<> (wire_encode(&Mood::A), wire_decode::<Mood>(&[]))
    };
}
"#
}

/// (B1) Rejected: the type and call names appear ONLY inside an `assert!`
/// string literal.
fn reject_names_only_in_string_literal() -> &'static str {
    r#"
#[test]
fn names_only_inside_a_string_literal() {
    assert!(false, "wire_encode(x) Mood wire_decode(y)");
}
"#
}

/// (B2) Rejected: the names appear ONLY in a comment.
fn reject_comment_only() -> &'static str {
    r#"
// Mood wire_encode(value) wire_decode(bytes)
#[test]
fn names_only_in_a_comment() {
    assert_eq!(1_u8 + 1_u8, 2_u8);
}
"#
}

/// (B3) Rejected: a `.` method call `.wire_decode::<Mood>(...)` (and a
/// `.wire_encode()` method) inside a macro; method calls are `MethodCall`,
/// never counted call-sites.
fn reject_method_calls_in_macro() -> &'static str {
    r#"
#[derive(serde::Serialize, serde::Deserialize)]
enum Mood { A, B }

#[test]
fn method_forms_only() {
    let bytes = vec![0_u8];
    assert_eq!(
        bytes.wire_decode::<Mood>().unwrap_or(Mood::A),
        Mood::A
    );
    assert_eq!(bytes.wire_encode().len(), 1);
}
"#
}

/// (B4) Rejected: `fn wire_encode()` appears ONLY as a function DEFINITION
/// (a real `wire_decode` call is present, so the missing encode proves the
/// definition does not count).
fn reject_fn_wire_encode_definition_only() -> &'static str {
    r#"
struct Mood;

fn wire_encode() -> u8 {
    0
}

#[test]
fn definition_only() {
    let value = Mood;
    let decoded = vec![wire_decode::<Mood>(&[0_u8]).unwrap_or(Mood)];
    let _ = (value, decoded, wire_encode);
}
"#
}

/// (B4 macro_rules counterfactual) Rejected: the only `wire_encode` token is
/// a function definition INSIDE a `macro_rules!` body. The walker token-scans
/// the `macro_rules!` body syntactically (it never expands rules) and
/// recognizes the definition by its preceding `fn` token, so it is not a
/// call-site; a separate real `wire_decode::<Mood>` call inside a macro IS
/// counted, which leaves `encode_calls == 0` and the evidence rejects with
/// the exact REJECTION. The macro also has a no-op arm, and the invocation
/// `m!(noop);` exercises that empty arm — the invocation expands to nothing
/// relevant, while the `() => { fn wire_encode() {} }` definition arm stays
/// in the `macro_rules!` AST body so the token walker still sees only a
/// definition, never a call.
fn reject_fn_wire_encode_definition_in_macro_rules_body() -> &'static str {
    r#"
#[derive(serde::Serialize, serde::Deserialize)]
enum Mood { A }

macro_rules! m {
    (noop) => {};
    () => {
        fn wire_encode() {}
    };
}
m!(noop);

#[test]
fn macro_rules_definition_does_not_count() {
    let bytes = vec![0_u8];
    assert_eq!(wire_decode::<Mood>(&bytes).is_err(), true);
}
"#
}

/// (B5) Rejected: a real `wire_encode` call in a macro but `wire_decode` is
/// missing entirely.
fn reject_wire_encode_only_missing_decode() -> &'static str {
    r#"
#[derive(serde::Serialize, serde::Deserialize)]
enum Mood { A }

#[test]
fn encode_only() {
    let mood = Mood::A;
    let frame = vec![wire_encode(&mood).unwrap()];
    assert_eq!(frame.len(), 1);
}
"#
}

/// (B6) Rejected: the type name appears ONLY in a `use` item while BOTH
/// codec calls appear inside macros — `use` imports never count.
fn reject_type_name_only_in_use_item() -> &'static str {
    r#"
use crate::mood::Mood;

#[test]
fn imported_type_only() {
    let bytes = vec![0_u8];
    assert_eq!(wire_encode(&bytes).unwrap().len(), 1);
    assert_eq!(wire_decode::<Vec<u8>>(&bytes).unwrap().len(), 1);
}
"#
}

/// (B6 full-source macro counterfactual) Rejected: the ONLY type-name and
/// codec-name occurrences are `use` items INSIDE macro tokens. Both `use`
/// items sit at true item starts (the first token of the macro stream, and
/// the token right after the previous statement's `;`), so the walker
/// suppresses them; the `Mood` and `wire_encode` idents yield neither a type
/// reference nor a codec call, and the body has no codec call at all.
fn reject_use_items_only_inside_macro_tokens() -> &'static str {
    r#"
macro_rules! m {
    ($($tokens:tt)*) => { $($tokens)* };
}

m! {
    use crate::wire::codec::wire_encode;
    use crate::mood::Mood;
}

#[test]
fn use_items_inside_macro_tokens_only() {
    let bytes = vec![0_u8];
    assert_eq!(bytes.len(), 1);
    assert_eq!(bytes.is_empty(), false);
}
"#
}

/// (B7) Rejected: the ONLY type-name occurrence is a visibility-restricted
/// import `pub(crate) use crate::mood::Mood;` (top level and inside macro
/// tokens). Both codec calls are real macro call-sites that would otherwise
/// pass (the exact accepted A6 shape), so the failure proves that a
/// `pub(crate) use` item — whose `use` token sits right after the
/// parenthesized `pub` restriction — is still a `use` import and yields no
/// type evidence.
fn reject_pub_restricted_use_import() -> &'static str {
    r#"
macro_rules! m {
    ($($tokens:tt)*) => { $($tokens)* };
}

pub(crate) use crate::mood::Mood;

m! {
    pub(crate) use crate::mood::Mood;
}

#[test]
fn restricted_import_only() {
    let bytes = vec![0_u8];
    assert!(matches!(wire_encode(&bytes).is_ok(), true));
    assert!(matches!(wire_decode::<Vec<u8>>(&bytes).is_err(), true));
}
"#
}

#[test]
fn macro_nested_codec_calls_are_accepted_and_non_call_evidence_stays_rejected() {
    let mut failures = Vec::new();

    // (A) accepted complete literal sources
    record(
        &mut failures,
        "(A1) both calls only inside assert_eq! is accepted",
        &evidence(NAME, "enum", accept_assert_eq_only()),
    );
    record(
        &mut failures,
        "(A2) both calls only inside assert!(matches!(...)) is accepted",
        &evidence(NAME, "enum", accept_assert_matches_nested()),
    );
    record(
        &mut failures,
        "(A3) calls only in a let initializer macro (vec![...]) is accepted",
        &evidence(NAME, "enum", accept_let_initializer_macro()),
    );
    record(
        &mut failures,
        "(A4) qualified and turbofish forms inside macros are accepted",
        &evidence(NAME, "enum", accept_qualified_and_turbofish_in_macros()),
    );
    record(
        &mut failures,
        "(A5) reduced TransactionInfo source with calls only in the two assert_eq! invocations is accepted through the struct gate",
        &evidence("TransactionInfo", "struct", accept_transaction_info_full_source()),
    );
    record(
        &mut failures,
        "(A6) macro-only enum proof is accepted through the shared evidence function",
        &evidence(NAME, "enum", accept_macro_only_enum_proof()),
    );
    record(
        &mut failures,
        "(A7) nested `fn() -> Mood` arrow inside the turbofish angles is accepted",
        &evidence(NAME, "enum", accept_nested_arrow_in_turbofish()),
    );
    record(
        &mut failures,
        "(A8) `impl Trait + use<>` precise capture followed by codec calls in the SAME macro token stream does not suppress them",
        &evidence(NAME, "enum", accept_precise_capture_use_not_an_import()),
    );

    // (B) rejected complete literal sources, each against the exact
    // production message of codec_evidence.rs:408-410.
    record_rejection(
        &mut failures,
        "(B1) names only in an assert string literal is rejected",
        evidence(NAME, "enum", reject_names_only_in_string_literal()),
        REJECTION,
    );
    record_rejection(
        &mut failures,
        "(B2) comment only is rejected",
        evidence(NAME, "enum", reject_comment_only()),
        REJECTION,
    );
    record_rejection(
        &mut failures,
        "(B3) method .wire_decode(...) in a macro is rejected",
        evidence(NAME, "enum", reject_method_calls_in_macro()),
        REJECTION,
    );
    record_rejection(
        &mut failures,
        "(B4) fn wire_encode() definition only is rejected",
        evidence(NAME, "enum", reject_fn_wire_encode_definition_only()),
        REJECTION,
    );
    record_rejection(
        &mut failures,
        "(B4 macro_rules counterfactual) fn wire_encode() defined in a macro_rules body is not counted as a call",
        evidence(
            NAME,
            "enum",
            reject_fn_wire_encode_definition_in_macro_rules_body(),
        ),
        REJECTION,
    );
    record_rejection(
        &mut failures,
        "(B5) wire_encode only / missing decode is rejected",
        evidence(NAME, "enum", reject_wire_encode_only_missing_decode()),
        REJECTION,
    );
    record_rejection(
        &mut failures,
        "(B6) type name only in a use item with both calls in macros is rejected",
        evidence(NAME, "enum", reject_type_name_only_in_use_item()),
        REJECTION,
    );
    record_rejection(
        &mut failures,
        "(B6 macro counterfactual) use items inside macro tokens are neither codec calls nor type references",
        evidence(NAME, "enum", reject_use_items_only_inside_macro_tokens()),
        REJECTION,
    );
    record_rejection(
        &mut failures,
        "(B7) pub(crate) use import yields no type evidence even with macro call-sites that otherwise pass",
        evidence(NAME, "enum", reject_pub_restricted_use_import()),
        REJECTION,
    );

    assert!(
        failures.is_empty(),
        "round-15 codec-macro-evidence fixture failures:\n{}",
        failures.join("\n")
    );
}
