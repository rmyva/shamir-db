//! Source-u64 → typed-DTO mapping evidence (task #2072). Every test drives
//! `mapping::` constructors from raw source `u64` values and pushes the
//! result through the server's own wire pipeline (`serde` → msgpack →
//! `QueryValue` decode → named msgpack), never through the legacy
//! `u64 as i64` projection — except the named control, which pins the
//! legacy reply bytes to prove the mapping changes nothing in range.

use num_bigint::BigInt;
use serde::Serialize;
use shamir_types::access::Actor;
use shamir_types::types::common::TMap;
use shamir_types::types::value::QueryValue;

use super::super::{
    mapping, ChangeOpKind, ChangesSinceEvent, ChangesSinceRecordChange, ChangesSinceResponse,
};

const ABOVE_I64: u64 = 9_223_372_036_854_775_809; // i64::MAX + 2

/// The engine's `to_qv` (`execute/core/helpers.rs:105`) is exactly this
/// msgpack round-trip; reproduced here because `shamir-query-types` cannot
/// depend on the engine crate.
fn to_qv_like<T: Serialize>(v: &T) -> QueryValue {
    let bytes = rmp_serde::to_vec_named(v).expect("named msgpack encode");
    rmp_serde::from_slice(&bytes).expect("QueryValue decode")
}

/// The wire bytes the server emits for a `QueryValue` payload.
fn wire_bytes(payload: &QueryValue) -> Vec<u8> {
    rmp_serde::to_vec_named(payload).expect("named msgpack encode")
}

/// VERBATIM legacy projection from the live producer
/// (`execute/admin_db/admin_retention.rs:249-266`): every position goes
/// through `u64 as i64`, the outer keys are emitted in the live order
/// (`changes_since`, `events`, `gap_at`, then `visible_through` only when
/// `Some`), events through the `to_qv` msgpack round-trip, and `gap_at`
/// as `QueryValue::Null` when there is no gap.
fn legacy_reply_payload(
    changes_since: u64,
    events_qv: Vec<QueryValue>,
    gap_at: Option<u64>,
    visible_through: Option<u64>,
) -> QueryValue {
    let mut payload = TMap::default();
    payload.insert(
        "changes_since".to_string(),
        QueryValue::Int(changes_since as i64),
    );
    payload.insert("events".to_string(), QueryValue::List(events_qv));
    payload.insert(
        "gap_at".to_string(),
        match gap_at {
            Some(v) => QueryValue::Int(v as i64),
            None => QueryValue::Null,
        },
    );
    if let Some(w) = visible_through {
        payload.insert("visible_through".to_string(), QueryValue::Int(w as i64));
    }
    QueryValue::Map(payload)
}

fn mapping_source_event(
    commit_version: u64,
    tx_id: u64,
    timestamp_ns: u64,
    actor: Actor,
) -> ChangesSinceEvent {
    mapping::event_from_source(
        "main",
        commit_version,
        tx_id,
        actor,
        timestamp_ns,
        vec![
            mapping::record_change_from_source(
                "items",
                &[0u8, 1, 2, 3],
                ChangeOpKind::Put,
                Some(&[9u8; 4]),
            ),
            mapping::record_change_from_source("items", &[4u8, 5], ChangeOpKind::Delete, None),
        ],
    )
}

fn mapping_source_response(actor: Actor) -> ChangesSinceResponse {
    mapping::response_from_source(
        ABOVE_I64,
        vec![mapping_source_event(u64::MAX, ABOVE_I64, u64::MAX, actor)],
        Some(u64::MAX),
        Some(ABOVE_I64),
    )
}

#[test]
fn mapping_preserves_positions_above_i64_max_and_at_u64_max() {
    // Server pipeline on the MAPPED payload: u64s above i64::MAX promote to
    // QueryValue::Big (decimal string) and decode back EXACTLY.
    let mapped = mapping_source_response(Actor::User(42));
    let payload = to_qv_like(&mapped);
    let decoded = ChangesSinceResponse::from_query_value(&payload).expect("mapping decodes");
    assert_eq!(decoded, mapped);
    assert_eq!(decoded.changes_since, ABOVE_I64);
    assert_eq!(decoded.visible_through, Some(ABOVE_I64));
    assert_eq!(decoded.gap_at, Some(u64::MAX));
    assert_eq!(decoded.events[0].commit_version, u64::MAX);
    assert_eq!(decoded.events[0].tx_id, ABOVE_I64);
    assert_eq!(decoded.events[0].timestamp_ns, u64::MAX);

    // The same source values through the LIVE legacy projection: every one
    // is cast `as i64`, wrapping negative, and the typed decode REFUSES —
    // the data is unrecoverable on today's wire.
    let event_qv = to_qv_like(&mapped.events[0]);
    let legacy = legacy_reply_payload(ABOVE_I64, vec![event_qv], Some(u64::MAX), Some(ABOVE_I64));
    let legacy_decode = ChangesSinceResponse::from_query_value(&legacy);
    assert!(
        legacy_decode.is_err(),
        "legacy as-i64 projection must not decode {ABOVE_I64}/u64::MAX positions"
    );
    // Spot-check the corruption itself: u64::MAX wraps to i64 -1.
    assert_eq!(u64::MAX as i64, -1, "u64::MAX wraps to i64 -1");
    // And the Big form keeps the exact digits.
    assert_eq!(
        to_qv_like(&ABOVE_I64),
        QueryValue::Big(BigInt::from(ABOVE_I64)),
        "pipeline promotes above-i64::MAX u64s to Big"
    );
}

#[test]
fn mapping_carries_every_actor_variant_intact() {
    for actor in [Actor::System, Actor::Admin(43), Actor::User(42)] {
        let mapped = mapping_source_response(actor.clone());
        let payload = to_qv_like(&mapped);
        let decoded = ChangesSinceResponse::from_query_value(&payload).expect("decodes");
        assert_eq!(decoded.events[0].actor, actor);
    }
}

#[test]
fn mapping_keeps_op_variants_and_bin_vs_array_record_bytes() {
    let event = mapping_source_event(5, 7, 1_000, Actor::User(42));
    let payload = to_qv_like(&event);
    let QueryValue::Map(map) = &payload else {
        panic!("event payload must be a map");
    };
    let QueryValue::List(changes) = map.get("changes").expect("changes") else {
        panic!("changes must be a list");
    };
    let QueryValue::Map(put) = &changes[0] else {
        panic!("put change must be a map");
    };
    // KEY: MessagePack BIN (the server's serde_bytes_compat path).
    assert!(matches!(put.get("key"), Some(QueryValue::Bin(bytes)) if bytes[..] == [0u8, 1, 2, 3]));
    assert_eq!(put.get("op"), Some(&QueryValue::Str("Put".to_string())));
    // VALUE: array of byte integers (serde_opt_bytes_compat + fixarray), NOT bin.
    assert!(matches!(put.get("value"),
    Some(QueryValue::List(bytes))
        if bytes == &vec![
            QueryValue::Int(9),
            QueryValue::Int(9),
            QueryValue::Int(9),
            QueryValue::Int(9),
        ]));
    // DELETE: no value at all.
    let QueryValue::Map(del) = &changes[1] else {
        panic!("delete change must be a map");
    };
    assert!(matches!(del.get("value"), Some(QueryValue::Null)));
    assert!(matches!(del.get("key"), Some(QueryValue::Bin(bytes)) if bytes[..] == [4u8, 5]));
    assert_eq!(del.get("op"), Some(&QueryValue::Str("Delete".to_string())));
}

/// CONTROL (named): for the exercised in-range payload (seqid within the
/// representable range, ≤ i64::MAX), the mapping pipeline produces
/// BYTE-IDENTICAL reply bytes to the verbatim legacy projection in
/// `admin_retention.rs` — with and without `visible_through`. This
/// demonstrates that switching the live path to
/// the mapping would not change today's wire for in-range payloads, while
/// the mapping stays UNUSED by the live emission in this lane.
#[test]
fn reply_control_mapping_bytes_are_identical_to_legacy_projection_in_range() {
    // Independently constructed fixture (no `mapping::*`, no `to_qv_like`
    // for the outer payload): cursor below the returned event's commit
    // version, no gap, and — when present — `visible_through` at the
    // event's committed version, all positions well inside `i64::MAX`.
    let event = ChangesSinceEvent {
        repo: "main".to_string(),
        commit_version: 50,
        tx_id: 7,
        actor: Actor::User(42),
        timestamp_ns: 1_000,
        changes: vec![ChangesSinceRecordChange {
            incarnation: None,
            table: "items".to_string(),
            key: vec![0u8, 1, 2, 3],
            op: ChangeOpKind::Put,
            value: Some(vec![9u8; 4]),
        }],
    };
    let legacy_events = vec![to_qv_like(&event)];
    // The MAPPED side is built from the same raw source values through the
    // mapping constructors, so a regression in `event_from_source` or
    // `record_change_from_source` changes these bytes and fails the control.
    let mapped_event = mapping::event_from_source(
        "main",
        50,
        7,
        Actor::User(42),
        1_000,
        vec![mapping::record_change_from_source(
            "items",
            &[0u8, 1, 2, 3],
            ChangeOpKind::Put,
            Some(&[9u8; 4]),
        )],
    );

    for visible_through in [Some(50u64), None] {
        let legacy = legacy_reply_payload(41, legacy_events.clone(), None, visible_through);
        let mapped =
            mapping::response_from_source(41, vec![mapped_event.clone()], None, visible_through);
        let mapped_payload = to_qv_like(&mapped);
        assert_eq!(
            wire_bytes(&legacy),
            wire_bytes(&mapped_payload),
            "mapping must be byte-identical to the legacy projection in range"
        );
    }
}
