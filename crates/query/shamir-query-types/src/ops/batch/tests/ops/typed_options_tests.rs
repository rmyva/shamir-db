//! Query-language v5 typed request options: wire round-trip + strictness.
//!
//! Covers the `BatchRequest` v5 contract: typed `durability` /
//! `index_visibility` / `isolation` enums round-trip through the numeric
//! wire codec, string identifiers are refused on the wire, unknown
//! top-level member keys are refused (`deny_unknown_fields`), and the
//! removed `durability: "async_index"` string no longer decodes.

use crate::batch::{BatchLimits, BatchRequest, IndexVisibility, IsolationLevel, RequestDurability};
use crate::wire::codec::{wire_decode, wire_encode};
use crate::wire::CURRENT_QUERY_LANG_VERSION;
use rmp::encode::{write_map_len, write_uint};
use shamir_collections::new_map;

fn string_frame(value: &str) -> Vec<u8> {
    let mut out = Vec::new();
    rmp::encode::write_str(&mut out, value).expect("str");
    out
}

/// (a) v5 round trip: durability Synced + index_visibility Async +
/// isolation Serializable round-trip equal through the numeric codec.
#[test]
fn v5_typed_options_roundtrip() {
    let req = BatchRequest::default()
        .with_id(7)
        .with_name(None)
        .with_transactional(true)
        .with_isolation(Some(IsolationLevel::Serializable))
        .with_durability(Some(RequestDurability::Synced))
        .with_index_visibility(Some(IndexVisibility::Async))
        .with_visibility_wait(None)
        .with_queries(new_map())
        .with_return_all(true)
        .with_return_only(None)
        .with_limits(BatchLimits::default())
        .with_interner_epochs(Default::default())
        .with_scopes(Vec::new());
    let bytes = wire_encode(&req).expect("numeric encode");
    let back: BatchRequest = wire_decode(&bytes).expect("numeric decode");
    assert_eq!(req, back);
}

/// (b) An unknown durability string is refused: the numeric wire refuses
/// every string enum identifier, so `"walpay"` cannot decode.
#[test]
fn unknown_durability_string_is_rejected() {
    let bytes = string_frame("walpay");
    assert!(
        wire_decode::<RequestDurability>(&bytes).is_err(),
        "unknown durability value must not decode"
    );
    // The known names still decode through their numeric identifiers.
    let known = wire_encode(&RequestDurability::Synced).expect("encode");
    assert_eq!(
        wire_decode::<RequestDurability>(&known).expect("decode"),
        RequestDurability::Synced
    );
}

/// (c) deny_unknown_fields: an out-of-range top-level member key (99) is
/// refused by the numeric request decoder.
#[test]
fn unknown_top_level_key_is_rejected() {
    let mut frame = Vec::new();
    write_map_len(&mut frame, 1).expect("map header");
    write_uint(&mut frame, 99).expect("member key");
    write_uint(&mut frame, 0).expect("member value");
    assert!(
        wire_decode::<BatchRequest>(&frame).is_err(),
        "unknown BatchRequest member key must not decode"
    );
}

/// (d) The old `durability: "async_index"` string is refused in v5: the
/// numeric wire refuses string identifiers and the variant is removed.
#[test]
fn legacy_async_index_durability_string_is_rejected() {
    let bytes = string_frame("async_index");
    assert!(
        wire_decode::<RequestDurability>(&bytes).is_err(),
        "removed durability async_index value must not decode"
    );
    let bytes = string_frame("synced");
    assert!(
        wire_decode::<RequestDurability>(&bytes).is_err(),
        "named durability string must not decode on the numeric wire"
    );
}

/// (e) `index_visibility` numeric identifiers decode to
/// [`IndexVisibility::Async`] / [`IndexVisibility::Sync`], and the wire
/// names stay stable for diagnostics.
#[test]
fn index_visibility_wire_names() {
    let bytes = wire_encode(&IndexVisibility::Async).expect("encode");
    assert_eq!(
        wire_decode::<IndexVisibility>(&bytes).expect("decode"),
        IndexVisibility::Async
    );
    let bytes = wire_encode(&IndexVisibility::Sync).expect("encode");
    assert_eq!(
        wire_decode::<IndexVisibility>(&bytes).expect("decode"),
        IndexVisibility::Sync
    );

    assert_eq!(IndexVisibility::Async.as_str(), "async");
    assert_eq!(IndexVisibility::Sync.as_str(), "sync");
}

/// (f) The wire constant is v5; enum wire names are stable.
#[test]
fn query_lang_version_is_five_and_names_are_stable() {
    assert_eq!(CURRENT_QUERY_LANG_VERSION, 5);
    assert_eq!(RequestDurability::Buffered.as_str(), "buffered");
    assert_eq!(RequestDurability::Synced.as_str(), "synced");
    assert_eq!(IsolationLevel::Snapshot.as_str(), "snapshot");
    assert_eq!(IsolationLevel::Serializable.as_str(), "serializable");
    assert_eq!(IsolationLevel::Pessimistic.as_str(), "pessimistic");
}

/// The legacy `"level3"` isolation alias is dropped: refused in v5 (both
/// as a wire string identifier and as an absent variant).
#[test]
fn legacy_level3_isolation_alias_is_rejected() {
    let bytes = string_frame("level3");
    assert!(
        wire_decode::<IsolationLevel>(&bytes).is_err(),
        "dropped level3 alias must not decode"
    );
    let bytes = string_frame("snapshot");
    assert!(
        wire_decode::<IsolationLevel>(&bytes).is_err(),
        "named isolation string must not decode on the numeric wire"
    );
}
