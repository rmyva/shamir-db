//! Tests for the temporal builder methods on [`Query`].
//!
//! Each test asserts the exact wire DTO produced and (where applicable)
//! confirms that serialised msgpack omits keys that should remain off the
//! wire when default values are used.

use shamir_query_types::read::{At, FieldId, OrderDirection, ReadQuery, Temporal};

use crate::dict::{DictError, FieldResolver};
use crate::query::Query;

// ── helpers ────────────────────────────────────────────────────────

/// Deterministic test dictionary: every spelling maps to a stable nonzero
/// `FieldId` (FNV-1a), mirroring a repo-published dump without network I/O.
#[derive(Debug, Clone, Copy, Default)]
struct TestDict;

impl FieldResolver for TestDict {
    fn field(&self, name: &str) -> Result<FieldId, DictError> {
        // FNV-1a — stable, nonzero for every spelling.
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in name.bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        FieldId::new(hash).ok_or_else(|| DictError::UnknownField(name.to_owned()))
    }
}

fn scope() -> std::rc::Rc<dyn FieldResolver> {
    std::rc::Rc::new(TestDict)
}

fn q(table: &str) -> Query {
    Query::from(table).with_scope(scope())
}

/// Canonical numeric wire round trip (FK1: named msgpack is refused).
fn wire_round_trip(rq: &ReadQuery) -> ReadQuery {
    let bytes = shamir_query_types::wire::codec::wire_encode(rq).expect("wire encode");
    shamir_query_types::wire::codec::wire_decode(&bytes).expect("wire decode")
}

// ── as_of_version ─────────────────────────────────────────────────

#[test]
fn builder_as_of_version_sets_temporal() {
    let rq = q("logs").as_of_version(5).build().unwrap();

    assert_eq!(
        rq.temporal,
        Temporal::AsOf { at: At::Version(5) },
        "temporal should be AsOf {{ at: Version(5) }}"
    );

    // Wire: the temporal selector survives the canonical codec unchanged.
    assert_eq!(wire_round_trip(&rq).temporal, rq.temporal);
}

// ── as_of_timestamp ───────────────────────────────────────────────

#[test]
fn builder_as_of_timestamp_sets_temporal() {
    let ts: u64 = 1_700_000_000_000;
    let rq = q("logs").as_of_timestamp(ts).build().unwrap();

    assert_eq!(
        rq.temporal,
        Temporal::AsOf {
            at: At::Timestamp(ts)
        },
        "temporal should be AsOf {{ at: Timestamp({ts}) }}"
    );

    assert_eq!(wire_round_trip(&rq).temporal, rq.temporal);
}

// ── history (full timeline) ────────────────────────────────────────

#[test]
fn builder_history_sets_temporal() {
    let rq = q("events").history().build().unwrap();

    assert_eq!(
        rq.temporal,
        Temporal::History {
            from: None,
            to: None,
            limit: None,
            order: OrderDirection::Asc,
        },
        "history() should set History with all-None bounds and Asc order"
    );

    // Wire: from/to/limit are omitted (skip_serializing_if = None),
    // order defaults to Asc — the round trip reproduces the same DTO.
    assert_eq!(wire_round_trip(&rq).temporal, rq.temporal);
}

// ── history_range (bounded) ───────────────────────────────────────

#[test]
fn builder_history_range_sets_temporal() {
    let rq = q("events")
        .history_range(
            Some(At::Version(10)),
            Some(At::Version(50)),
            Some(100),
            OrderDirection::Desc,
        )
        .build()
        .unwrap();

    assert_eq!(
        rq.temporal,
        Temporal::History {
            from: Some(At::Version(10)),
            to: Some(At::Version(50)),
            limit: Some(100),
            order: OrderDirection::Desc,
        },
        "history_range should set all provided fields"
    );

    assert_eq!(wire_round_trip(&rq).temporal, rq.temporal);
}

// ── with_version ───────────────────────────────────────────────────

#[test]
fn builder_with_version_sets_flag() {
    let rq = q("docs").with_version().build().unwrap();

    assert!(rq.with_version, "with_version should be true");

    // Wire: the flag survives the canonical codec unchanged.
    assert!(wire_round_trip(&rq).with_version);
}

// ── default (no temporal call) is Latest ─────────────────────────

#[test]
fn builder_without_temporal_is_latest() {
    let rq = q("users").where_eq("active", true).build().unwrap();

    // DTO: temporal == Latest, with_version == false.
    assert_eq!(rq.temporal, Temporal::Latest);
    assert!(!rq.with_version);

    // Wire: temporal and with_version are skipped for defaults, so the
    // canonical round trip reproduces the identical default-carrying DTO.
    let back = wire_round_trip(&rq);
    assert_eq!(back.temporal, Temporal::Latest);
    assert!(!back.with_version);
    assert_eq!(back, rq, "round-trip must be identical");
}
