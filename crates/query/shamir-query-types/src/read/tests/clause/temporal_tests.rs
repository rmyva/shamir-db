//! Serde round-trip tests for `Temporal` and `At` — every variant
//! and the partial-fields case for `History`.

use crate::read::{At, OrderDirection, Temporal};

fn wire_bytes<T: serde::Serialize>(v: &T) -> Vec<u8> {
    crate::wire::codec::wire_encode(v).expect("numeric serialize")
}

fn from_wire<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> T {
    crate::wire::codec::wire_decode(bytes).expect("numeric deserialize")
}

/// `At::Version` round-trips with the expected wire shape.
#[test]
fn at_version_round_trip() {
    let at = At::Version(42);
    let bytes = wire_bytes(&at);
    assert_eq!(bytes, b"\x81\x00\x2a");

    let back: At = from_wire(&bytes);
    assert_eq!(back, at);
}

/// `At::Timestamp` round-trips with the expected wire shape.
#[test]
fn at_timestamp_round_trip() {
    let at = At::Timestamp(1_700_000_000_000);
    let bytes = wire_bytes(&at);
    assert_eq!(bytes, b"\x81\x01\xcf\x00\x00\x01\x8b\xcf\xe5\x68\x00");

    let back: At = from_wire(&bytes);
    assert_eq!(back, at);
}

/// `Temporal::Latest` is the default and serializes as expected.
#[test]
fn temporal_latest_default() {
    let t = Temporal::default();
    assert!(matches!(t, Temporal::Latest));
    assert!(t.is_latest());
}

/// `Temporal::AsOf` round-trips.
#[test]
fn temporal_as_of_round_trip() {
    let t = Temporal::AsOf {
        at: At::Version(99),
    };
    let bytes = wire_bytes(&t);
    assert_eq!(bytes, b"\x81\x01\x81\x00\x81\x00\x63");

    let back: Temporal = from_wire(&bytes);
    assert_eq!(back, t);
    assert!(!back.is_latest());
}

/// `Temporal::History` with all fields set round-trips.
#[test]
fn temporal_history_full_round_trip() {
    let t = Temporal::History {
        from: Some(At::Version(1)),
        to: Some(At::Timestamp(2000)),
        limit: Some(100),
        order: OrderDirection::Desc,
    };
    let bytes = wire_bytes(&t);
    assert_eq!(
        bytes,
        b"\x81\x02\x84\x00\x81\x00\x01\x01\x81\x01\xcd\x07\xd0\x02\x64\x03\x01"
    );

    let back: Temporal = from_wire(&bytes);
    assert_eq!(back, t);
}

/// `Temporal::History` with only `from` set (partial fields) round-trips
/// and omits the unset optional fields.
#[test]
fn temporal_history_partial_from_only() {
    let t = Temporal::History {
        from: Some(At::Version(5)),
        to: None,
        limit: None,
        order: OrderDirection::Asc,
    };
    let bytes = wire_bytes(&t);
    // `to`, `limit` absent; `order` present at slot 3 (0 = asc).
    assert_eq!(bytes, b"\x81\x02\x82\x00\x81\x00\x05\x03\x00");

    let back: Temporal = from_wire(&bytes);
    assert_eq!(back, t);
}

/// `Temporal::History` with only `limit` set (partial fields) round-trips.
#[test]
fn temporal_history_partial_limit_only() {
    let t = Temporal::History {
        from: None,
        to: None,
        limit: Some(50),
        order: OrderDirection::Asc,
    };
    let bytes = wire_bytes(&t);
    assert_eq!(bytes, b"\x81\x02\x82\x02\x32\x03\x00");

    let back: Temporal = from_wire(&bytes);
    assert_eq!(back, t);
}

/// `Temporal::History` deserializes from msgpack that omits `order` —
/// defaults to `Asc`.
#[test]
fn temporal_history_order_defaults_to_asc() {
    // Numeric History with only `from` = At::Timestamp(100); the omitted
    // `order` slot defaults to Asc (0).
    let bytes = b"\x81\x02\x81\x00\x81\x01\x64";
    let t: Temporal = from_wire(bytes);
    match t {
        Temporal::History {
            from,
            to,
            limit,
            order,
        } => {
            assert_eq!(from, Some(At::Timestamp(100)));
            assert_eq!(to, None);
            assert_eq!(limit, None);
            assert_eq!(order, OrderDirection::Asc);
        }
        other => panic!("expected History, got {other:?}"),
    }
}
