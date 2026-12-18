//! Numeric-wire back-compat test for the §0 invariant: a `ReadQuery` payload
//! with NO `temporal`/`with_version` slots decodes to `Latest`/`false` and
//! re-encodes WITHOUT adding those slots.

use crate::read::{At, ReadQuery, Temporal};

fn wire_bytes<T: serde::Serialize>(v: &T) -> Vec<u8> {
    crate::wire::codec::wire_encode(v).expect("numeric serialize")
}

fn from_wire<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> T {
    crate::wire::codec::wire_decode(bytes).expect("numeric deserialize")
}

/// A pre-temporal ReadQuery payload round-trips without adding
/// `temporal` or `with_version` slots.
#[test]
fn read_query_without_temporal_fields_is_unchanged() {
    // {0:"users",1:Select::All} — Select is {0:[All tag 0],1:false};
    // slots 7 (temporal) and 8 (with_version) are absent entirely.
    let old_bytes = b"\x82\x00\xa5users\x01\x82\x00\x91\x00\x01\xc2";

    let parsed: ReadQuery = from_wire(old_bytes);
    assert_eq!(parsed.temporal, Temporal::Latest);
    assert!(!parsed.with_version);

    // Re-encode — the temporal/with_version slots must NOT appear.
    assert_eq!(wire_bytes(&parsed), old_bytes);
}

/// When `temporal` is explicitly `Latest` and `with_version` is `false`,
/// the encoded output still omits both slots (skip_serializing_if).
#[test]
fn read_query_explicit_latest_and_false_with_version_omitted() {
    let rq = ReadQuery::new("orders");
    assert_eq!(
        wire_bytes(&rq),
        b"\x82\x00\xa6orders\x01\x82\x00\x91\x00\x01\xc2"
    );
}

/// A ReadQuery with `with_version: true` and a non-Latest temporal
/// serializes both slots onto the wire (7 temporal, 8 with_version).
#[test]
fn read_query_with_version_and_as_of_serialized() {
    let mut rq = ReadQuery::new("events");
    rq.with_version = true;
    rq.temporal = Temporal::AsOf {
        at: crate::read::At::Version(7),
    };

    let bytes = wire_bytes(&rq);
    // {0:"events",1:{0:[All tag 0],1:false},7:{1:{0:{0:7}}},8:true}
    assert_eq!(
        bytes,
        b"\x84\x00\xa6events\x01\x82\x00\x91\x00\x01\xc2\x07\x81\x01\x81\x00\x81\x00\x07\x08\xc3"
    );

    // Round-trip back.
    let back: ReadQuery = from_wire(&bytes);
    assert_eq!(back, rq);
    assert_eq!(back.temporal, Temporal::AsOf { at: At::Version(7) });
    assert!(back.with_version);
}
