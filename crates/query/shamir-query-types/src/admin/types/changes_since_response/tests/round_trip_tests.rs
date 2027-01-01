//! Wire round-trips for the typed `changes_since` response, including the
//! optional `visible_through` settlement sample and repository identity. The
//! encoded side uses serde mirror structs and `rmp_serde` named MessagePack.

use serde::Serialize;

use super::super::{
    ChangeOpKind, ChangesSinceEvent, ChangesSinceRecordChange, ChangesSinceResponse,
};
use num_bigint::BigInt;
use shamir_types::types::value::QueryValue;

const BIG: u64 = 9_007_199_254_740_993; // 2^53 + 1 — first unsafe-integer u64

fn sample_event(commit_version: u64) -> ChangesSinceEvent {
    ChangesSinceEvent {
        repo: "main".into(),
        commit_version,
        tx_id: 7,
        actor: shamir_types::access::Actor::User(42),
        timestamp_ns: BIG,
        changes: vec![ChangesSinceRecordChange {
            incarnation: None,
            table: "items".into(),
            key: vec![0u8, 1, 2, 3],
            op: ChangeOpKind::Put,
            value: Some(vec![9u8; 4]),
        }],
    }
}

/// Legacy payload shape omits all optional additions.
#[derive(Serialize)]
struct PreVis4cMirror {
    changes_since: u64,
    events: Vec<ChangesSinceEvent>,
    gap_at: Option<u64>,
}

fn decode(bytes: &[u8]) -> ChangesSinceResponse {
    rmp_serde::from_slice(bytes).expect("named msgpack decode")
}

#[test]
fn constructor_preserves_all_changes_since_reply_fields() {
    let response = ChangesSinceResponse::new(
        41,
        Vec::new(),
        Some(38),
        Some(40),
        Some("lineage-x".into()),
        Some(7),
    );
    assert_eq!(response.changes_since, 41);
    assert!(response.events.is_empty());
    assert_eq!(response.gap_at, Some(38));
    assert_eq!(response.visible_through, Some(40));
    assert_eq!(response.lineage_id.as_deref(), Some("lineage-x"));
    assert_eq!(response.history_epoch, Some(7));
}

#[test]
fn optional_identity_and_visibility_default_when_absent() {
    let response = ChangesSinceResponse::new(
        41,
        vec![sample_event(BIG)],
        None,
        Some(40),
        Some("00112233445566778899aabbccddeeff".to_owned()),
        Some(7),
    );
    assert_eq!(
        response,
        ChangesSinceResponse::new(
            41,
            vec![sample_event(BIG)],
            None,
            Some(40),
            Some("00112233445566778899aabbccddeeff".to_owned()),
            Some(7),
        )
    );
    let bytes = rmp_serde::to_vec_named(&response).unwrap();
    assert_eq!(decode(&bytes), response);

    let opaque = ChangesSinceResponse::new(
        response.changes_since,
        response.events.clone(),
        response.gap_at,
        response.visible_through,
        Some("s".to_owned()),
        response.history_epoch,
    );
    let bytes = rmp_serde::to_vec_named(&opaque).unwrap();
    assert_eq!(decode(&bytes), opaque);

    let old = PreVis4cMirror {
        changes_since: 41,
        events: vec![sample_event(BIG)],
        gap_at: Some(38),
    };
    let bytes = rmp_serde::to_vec_named(&old).unwrap();
    let decoded = decode(&bytes);
    assert_eq!(decoded.visible_through, None);
    assert_eq!(decoded.lineage_id, None);
    assert_eq!(decoded.history_epoch, None);
    assert_eq!(decoded.gap_at, Some(38));
    assert_eq!(decoded.changes_since, 41);
    assert_eq!(decoded.events, response.events);
}

#[test]
fn u64_positions_survive_native_msgpack_exactly() {
    let response = ChangesSinceResponse::new(
        BIG,
        vec![sample_event(u64::MAX)],
        Some(u64::MAX),
        Some(BIG),
        Some("00112233445566778899aabbccddeeff".to_owned()),
        Some(u64::MAX),
    );
    let bytes = rmp_serde::to_vec_named(&response).unwrap();
    assert_eq!(decode(&bytes), response);
}

#[test]
fn record_change_decodes_the_server_journal_shape() {
    // INDEPENDENT decode oracle: build the `QueryValue` map exactly as the
    // server's `to_qv` pipeline produces it from a `ChangelogEvent` —
    // `key` as `QueryValue::Bin` (the server's `serde_bytes_compat` calls
    // `serialize_bytes`) and `value` as an ARRAY OF BYTE INTEGERS (the
    // server's `serde_opt_bytes_compat` emits a transparent `Some` of a
    // slice, which rmp-serde renders as a fixarray under BytesMode::Normal)
    // — then decode into the DTO. This proves the DTO accepts the shape
    // the server actually emits.
    let mut actor = shamir_types::types::common::TMap::default();
    actor.insert("User".to_string(), QueryValue::Int(42));
    let mut change = shamir_types::types::common::TMap::default();
    change.insert("table".to_string(), QueryValue::Str("items".into()));
    change.insert("key".to_string(), QueryValue::Bin(vec![0u8, 1, 2, 3]));
    change.insert("op".to_string(), QueryValue::Str("Put".into()));
    // value arrives as an ARRAY OF BYTE INTEGERS (not bin) — see above.
    change.insert(
        "value".to_string(),
        QueryValue::List(vec![
            QueryValue::Int(9),
            QueryValue::Int(9),
            QueryValue::Int(9),
            QueryValue::Int(9),
        ]),
    );
    let mut event_map = shamir_types::types::common::TMap::default();
    event_map.insert("repo".to_string(), QueryValue::Str("main".into()));
    event_map.insert("commit_version".to_string(), QueryValue::Int(1));
    event_map.insert("tx_id".to_string(), QueryValue::Int(7));
    event_map.insert("actor".to_string(), QueryValue::Map(actor));
    event_map.insert("timestamp_ns".to_string(), QueryValue::Int(BIG as i64));
    event_map.insert(
        "changes".to_string(),
        QueryValue::List(vec![QueryValue::Map(change)]),
    );
    let bytes = rmp_serde::to_vec_named(&QueryValue::Map(event_map)).unwrap();
    let decoded: ChangesSinceEvent = rmp_serde::from_slice(&bytes).unwrap();
    assert_eq!(decoded, sample_event(1));
}

#[test]
fn dto_serialization_matches_the_server_adapters_exactly() {
    // OUTPUT oracle, mirroring the server's own adapters byte for byte:
    // - `serde_bytes_compat` calls serialize_bytes => key is msgpack bin
    //   (bin8 0xc4, length, payload).
    // - `serde_opt_bytes_compat` calls serialize_some(v.as_ref()); rmp-serde
    //   serializes Some transparently (NO option marker) and the &[u8] goes
    //   through collect_seq with BytesMode::Normal => a FIXARRAY of the four
    //   u8s. The DTO must behave IDENTICALLY (its adapter is the same
    //   helper), and the same bytes must round-trip back into the DTO.
    let event = sample_event(1);
    let bytes = rmp_serde::to_vec_named(&event).unwrap();
    let contains = |needle: &[u8]| bytes.windows(needle.len()).any(|w| w == needle);
    // key = [0,1,2,3]: bin8 marker, length 4, then the bytes.
    assert!(
        contains(&[0xc4, 0x04, 0x00, 0x01, 0x02, 0x03]),
        "key must serialize as msgpack bin8, bytes: {bytes:02x?}"
    );
    // value = Some([9,9,9,9]): fixarray 0x94 + four posfixints — the exact
    // shape the server's serde_opt_bytes_compat produces (an array, NOT
    // bin; Some is transparent under rmp-serde).
    assert!(
        contains(&[0x94, 0x09, 0x09, 0x09, 0x09]),
        "value must serialize exactly like the server adapter (fixarray), bytes: {bytes:02x?}"
    );
    // The same bytes must round-trip into the DTO.
    let decoded: ChangesSinceEvent = rmp_serde::from_slice(&bytes).unwrap();
    assert_eq!(decoded, event);
}

#[test]
fn from_query_value_accepts_decimal_string_positions_above_i64_max() {
    // QueryValue promotes integers above i64::MAX to `Big`.
    // `from_query_value` must read it back into exact u64s.
    let high = 9_223_372_036_854_775_809u64; // i64::MAX + 2
    let mut payload = shamir_types::types::common::TMap::default();
    payload.insert(
        "changes_since".to_string(),
        QueryValue::Big(BigInt::from(high)),
    );
    payload.insert("events".to_string(), QueryValue::List(Vec::new()));
    payload.insert("gap_at".to_string(), QueryValue::Null);
    payload.insert(
        "visible_through".to_string(),
        QueryValue::Big(BigInt::from(high)),
    );
    payload.insert("lineage_id".to_string(), QueryValue::Null);
    payload.insert("history_epoch".to_string(), QueryValue::Null);
    let decoded =
        ChangesSinceResponse::from_query_value(&QueryValue::Map(payload.clone())).unwrap();
    assert_eq!(decoded.changes_since, high);
    assert_eq!(decoded.visible_through, Some(high));
    assert_eq!(decoded.gap_at, None);
    assert_eq!(decoded.lineage_id, None);
    assert_eq!(decoded.history_epoch, None);
    payload.insert(
        "lineage_id".to_string(),
        QueryValue::Str("opaque-future-lineage".to_string()),
    );
    let decoded = ChangesSinceResponse::from_query_value(&QueryValue::Map(payload)).unwrap();
    assert_eq!(decoded.lineage_id.as_deref(), Some("opaque-future-lineage"));
}

#[test]
fn from_query_value_decodes_the_server_payload() {
    // The server builds the payload via msgpack(QueryValue) round-trip;
    // mirror that pipeline here: typed -> QueryValue -> from_query_value.
    let response =
        ChangesSinceResponse::new(41, vec![sample_event(BIG)], None, Some(40), None, None);
    let bytes = rmp_serde::to_vec_named(&response).unwrap();
    let payload: shamir_types::types::value::QueryValue = rmp_serde::from_slice(&bytes).unwrap();
    assert_eq!(
        ChangesSinceResponse::from_query_value(&payload).unwrap(),
        response
    );
}
