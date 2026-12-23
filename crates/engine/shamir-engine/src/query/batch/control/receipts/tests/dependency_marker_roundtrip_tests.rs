//! Round-trip regression (receipts, numeric wire): the skipped-Call
//! `visibility_dependency_pending` marker produced by
//! [`super::dependency::failure_result`] must survive a numeric
//! `wire_encode` / `wire_decode` roundtrip with its exact
//! `(commit_version, visible_through)` tuple intact (full `u64` range via
//! the fixed-width bytes), and a non-skipped user `Call` carrying the same
//! payload must never be treated as a visibility-dependency receipt.
//!
//! Wire rules honored: the derived `QueryResult` deserializer cannot decode
//! a result-bearing value, so the decoded value slot is recovered either as
//! a typed `QueryResultValue::Call` via `QueryResultValue::decode(bytes,
//! QueryResultValueKind::Call)` or left as raw `Unresolved` MessagePack —
//! both shapes are what `dependency::failure` accepts.

use shamir_query_types::read::query_result::{QueryResultValue, QueryResultValueKind};
use shamir_query_types::read::QueryResult;
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::write::DVal;

const MARKER_TAG: &str = "visibility_dependency_pending";

/// Recover the marker tuple from a wire-decoded result through
/// `dependency::failure`.
fn decoded_tuple(result: &QueryResult) -> Option<(u64, u64)> {
    super::super::dependency::failure(result)
}

#[test]
fn skipped_call_marker_roundtrips_through_numeric_wire_with_exact_tuple() {
    // High u64 values prove the fixed-width Binary carrier preserves the
    // full unsigned range (no i64/float truncation).
    let position = (u64::MAX, u64::MAX - 7);
    let original = super::super::dependency::failure_result(position)
        .expect("failure_result always succeeds in this carrier");
    assert!(original.skipped, "the marker carrier must be skipped");
    assert!(
        matches!(&original.value, Some(QueryResultValue::Call(_))),
        "the carrier must host the marker in the nearest typed variant (Call)"
    );

    // Value-level numeric wire roundtrip: encode the typed value, then
    // re-decode it through the request-directed `Call` entry point.
    let value = original
        .value
        .clone()
        .expect("failure_result always sets a value");
    let bytes = wire_encode(&value).expect("numeric encode of the marker value");
    let decoded_value = QueryResultValue::decode(&bytes, QueryResultValueKind::Call)
        .expect("numeric decode of the marker value");
    assert_eq!(
        decoded_value, value,
        "Call(DVal) marker must roundtrip byte-exact through the numeric codec"
    );

    let reconstructed = QueryResult {
        skipped: true,
        ..QueryResult::with_value(decoded_value)
    };
    assert_eq!(
        decoded_tuple(&reconstructed),
        Some(position),
        "failure() must recover the exact (commit_version, visible_through) tuple"
    );
    assert!(
        super::super::dependency::has_receipt(&reconstructed),
        "the decoded marker must still count as a receipt"
    );

    // Whole-result numeric wire roundtrip: the derived QueryResult decode
    // buffers the value slot as raw MessagePack (`Unresolved`), which is the
    // shape `dependency::failure` also accepts on the wire path.
    let encoded_result = wire_encode(&original).expect("numeric encode of the skipped QueryResult");
    let wire_result: QueryResult =
        wire_decode(&encoded_result).expect("numeric decode of the QueryResult envelope");
    assert!(wire_result.skipped, "skipped flag must survive the wire");
    let tuple_from_unresolved = decoded_tuple(&wire_result);
    assert_eq!(
        tuple_from_unresolved,
        Some(position),
        "failure() must recover the exact tuple from the wire-decoded raw marker"
    );
}

#[test]
fn non_skipped_user_call_with_same_payload_is_not_a_receipt() {
    // A user CALL that happens to return the marker-shaped array (same tag
    // and 16-byte payload) but is NOT skipped must not be treated as a
    // visibility-dependency receipt.
    let payload = DVal::Array(vec![
        DVal::String(MARKER_TAG.to_owned()),
        DVal::Binary(
            (u64::MAX)
                .to_le_bytes()
                .into_iter()
                .chain((u64::MAX - 7).to_le_bytes())
                .collect(),
        ),
    ]);

    let bytes = wire_encode(&payload).expect("numeric encode of the user Call payload");
    let decoded_value = QueryResultValue::decode(&bytes, QueryResultValueKind::Call)
        .expect("numeric decode of the user Call payload");
    let user_result = QueryResult::with_value(decoded_value);
    assert!(!user_result.skipped);
    assert_eq!(
        decoded_tuple(&user_result),
        None,
        "a non-skipped user Call with the identical payload must never be a receipt"
    );
    assert!(
        !super::super::dependency::has_receipt(&user_result),
        "has_receipt must also reject the non-skipped user Call carrier"
    );

    // The same check through the raw wire envelope: skipped defaults to
    // false on the wire, and failure() sees the same Unresolved shape.
    let encoded_result = wire_encode(&user_result).expect("numeric encode of the user QueryResult");
    let wire_result: QueryResult =
        wire_decode(&encoded_result).expect("numeric decode of the user QueryResult");
    assert!(!wire_result.skipped);
    assert_eq!(
        decoded_tuple(&wire_result),
        None,
        "the wire-decoded non-skipped user Call must not be a receipt"
    );
}
