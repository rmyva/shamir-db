//! Tests for the #2618 finding-9 stamp on the generic native request path
//! (`exchange_with_grants`, also the bytes the Node binding lowers through):
//! a stale query-language major must be replaced, a truly-omitted one (the
//! wire key absent, decoded to the legacy default `0`) must be filled, and
//! unversioned operations must stay byte-for-byte unchanged. Every encode
//! drives the SHARED production helper
//! [`encode_stamped_request_into`] — stamp and encode in one call — so the
//! bytes asserted here are the bytes the client actually emits.
//!
//! `CURRENT_QUERY_LANG_VERSION` is declared `pub const ...: u32 = 5`
//! (`db_message.rs`), so the negotiated major is used directly, with no
//! conversion.

use rmpv::Value;

use shamir_query_types::batch::VisibilityWait;
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::{DbRequest, CURRENT_QUERY_LANG_VERSION};

use crate::client::{encode_stamped_request_into, stamp_query_version};

const NEGOTIATED: u32 = CURRENT_QUERY_LANG_VERSION;

/// Encode `req` through the shared production helper (stamp + encode).
fn encode_stamped(req: &DbRequest) -> Vec<u8> {
    let mut buf = Vec::new();
    encode_stamped_request_into(&mut buf, req, NEGOTIATED).expect("encode stamped request");
    buf
}

fn tx_commit(query_version: u32) -> DbRequest {
    DbRequest::TxCommit {
        query_version,
        visibility_wait: Some(VisibilityWait::Bounded { timeout_ms: 1 }),
        db: "db".into(),
        tx_handle: 7,
    }
}

fn assert_stamped_major(bytes: &[u8]) {
    match wire_decode(bytes).expect("decode stamped TxCommit") {
        DbRequest::TxCommit { query_version, .. } => assert_eq!(query_version, NEGOTIATED),
        other => panic!("stamped bytes did not decode as TxCommit: {other:?}"),
    }
}

#[test]
fn stale_major_is_replaced_in_encoded_bytes() {
    let stale = tx_commit(NEGOTIATED - 1);
    let bytes = encode_stamped(&stale);
    assert_stamped_major(&bytes);
    // The emitted bytes differ from the caller's stale encoding.
    let stale_bytes = wire_encode(&stale).expect("encode stale TxCommit");
    assert_ne!(bytes, stale_bytes);
}

fn omitted_wire_tx_commit() -> Vec<u8> {
    // NUMERIC wire form, exactly as `IndexedKeys` emits it (see
    // `codec/indexed_keys.rs`): the root is a one-entry map keyed by the
    // `TxCommit` variant id `6` (`db_message.rs` `#[wire_codec(id = 6)]`),
    // and the payload is a map keyed by DECLARATION-ORDER field slots —
    // `0` query_version, `1` visibility_wait, `2` db, `3` tx_handle. Slot
    // `0` is OMITTED here, so this is a real missing `query_version` wire
    // key. The nested `Some(VisibilityWait::Bounded { timeout_ms: 1 })`
    // serializes as the `Bounded` variant id `1` (declaration order,
    // derive default) over its own slot map `{0: 1}`.
    let body = Value::Map(vec![(
        Value::Integer(6.into()),
        Value::Map(vec![
            (
                Value::Integer(1.into()),
                Value::Map(vec![(
                    Value::Integer(1.into()),
                    Value::Map(vec![(Value::Integer(0.into()), Value::Integer(1.into()))]),
                )]),
            ),
            (Value::Integer(2.into()), Value::String("db".into())),
            (Value::Integer(3.into()), Value::Integer(7.into())),
        ]),
    )]);
    let mut raw = Vec::new();
    rmpv::encode::write_value(&mut raw, &body).expect("encode numeric TxCommit map");
    raw
}

#[test]
fn omitted_major_is_filled_in_encoded_bytes() {
    // Decode the omitted-key bytes with the SAME `wire_decode` the Node
    // binding uses (not the server preflight): the missing `query_version`
    // key lands on the legacy serde default `0`, the exact in-memory
    // representation of omission.
    let raw = omitted_wire_tx_commit();
    let decoded = wire_decode(&raw).expect("decode omitted-key TxCommit");
    let DbRequest::TxCommit { query_version, .. } = &decoded else {
        panic!("omitted-key bytes did not decode as TxCommit");
    };
    assert_eq!(*query_version, 0);

    // The helper fills the omitted major into the emitted bytes for the
    // SAME decoded request.
    let bytes = encode_stamped(&decoded);
    assert_stamped_major(&bytes);
}

#[test]
fn wait_for_visibility_is_stamped_too() {
    let stale = DbRequest::WaitForVisibility {
        query_version: 2,
        db: "db".into(),
        repo: "repo".into(),
        version: 0,
        visibility_wait: VisibilityWait::Strict,
    };
    let bytes = encode_stamped(&stale);
    match wire_decode(&bytes).expect("decode stamped WaitForVisibility") {
        DbRequest::WaitForVisibility { query_version, .. } => {
            assert_eq!(query_version, NEGOTIATED)
        }
        other => panic!("stamped bytes did not decode as WaitForVisibility: {other:?}"),
    }
}

#[test]
fn unversioned_operations_keep_their_bytes() {
    let ping_bytes = wire_encode(&DbRequest::Ping).expect("encode Ping");
    let stamped_bytes = encode_stamped(&DbRequest::Ping);
    assert_eq!(ping_bytes, stamped_bytes);
    // Already-negotiated and unversioned requests are never cloned.
    assert!(matches!(
        stamp_query_version(&DbRequest::Ping, NEGOTIATED),
        std::borrow::Cow::Borrowed(_)
    ));
    assert!(matches!(
        stamp_query_version(&tx_commit(NEGOTIATED), NEGOTIATED),
        std::borrow::Cow::Borrowed(_)
    ));
}
