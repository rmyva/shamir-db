//! Wire-dict-3 client-codec oracles (brief 234): the request encode entry
//! and the sniffing reply decode entry, Named and Numeric.
//!
//! All literals are derived, never invented: `00` for the numeric `Ping`
//! root is the bare declaration id 0 (roots oracle
//! `shamir-query-types/src/wire/codec/tests/derive/converted/roots_side/`),
//! the numeric `tx_rolled_back` bytes come from `wire_encode` of the typed
//! value (declaration index 18, asserted explicitly below), and the reject
//! hex vectors are copied from the shared vector file
//! `shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json`
//! (family `reject`; the file has no `root`/`dbresponse-tx-rolled-back`
//! entry on this branch — reported in the round notes).

use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::wire::preflight::BodyCodec;
use shamir_query_types::wire::{DbRequest, DbResponse};

use crate::client::{decode_db_response, encode_request_into};

/// A request with a payload: the fielded `DbRequest::GetDdlOpStatus`
/// variant (declaration index 20, plain-string fields only).
fn payload_request() -> DbRequest {
    DbRequest::GetDdlOpStatus {
        db: "db".to_string(),
        repo: "repo".to_string(),
        table: "table".to_string(),
        op_id: "op".to_string(),
    }
}

/// (a) Named: byte-identical to `rmp_serde::to_vec_named` of the same typed
/// value, for the unit `Ping` and one payload request.
#[test]
fn named_request_bytes_equal_to_vec_named() {
    for req in [DbRequest::Ping, payload_request()] {
        let mut buf = Vec::new();
        encode_request_into(&mut buf, &req, BodyCodec::Named).expect("named encode");
        assert_eq!(
            buf,
            rmp_serde::to_vec_named(&req).expect("reference encode")
        );
    }
}

/// (b) Numeric: equals `wire_encode` of the same typed value; `Ping` is the
/// single byte `00` (bare declaration id 0). For the payload request the
/// root is asserted directly — not only helper-vs-helper — as the one-entry
/// map `{20: payload}`: fixmap header `81` followed by the declaration
/// index 20 of `GetDdlOpStatus` (roots oracle `request_tests.rs`, lines
/// 304-311, which pins `GetDdlOpStatus` to index 20).
#[test]
fn numeric_request_bytes_equal_wire_encode() {
    let mut buf = Vec::new();
    encode_request_into(&mut buf, &DbRequest::Ping, BodyCodec::Numeric).expect("numeric encode");
    assert_eq!(buf, vec![0x00]);
    assert_eq!(
        buf,
        wire_encode(&DbRequest::Ping).expect("reference encode")
    );

    let req = payload_request();
    let mut buf = Vec::new();
    encode_request_into(&mut buf, &req, BodyCodec::Numeric).expect("numeric encode");
    assert_eq!(buf, wire_encode(&req).expect("reference encode"));
    // The actual root, independent of both helpers: the numeric external-enum
    // map `{20: payload}` (index 20 from the request_tests.rs oracle above).
    assert_eq!(buf[0], 0x81, "one-entry numeric root map");
    assert_eq!(buf[1], 20, "GetDdlOpStatus declaration index");
}

/// The named reply surface is removed (§14): the retired named `Pong`
/// frame must fail closed at the strict reply entry.
#[test]
fn reply_entry_refuses_named_pong() {
    let bytes = rmp_serde::to_vec_named(&DbResponse::Pong).expect("named pong");
    match decode_db_response(&bytes) {
        Err(crate::error::ClientError::Decode(_)) => {}
        other => panic!("named pong must be refused, got {other:?}"),
    }
}

/// The reply entry accepts the numeric `Pong` bytes (`00`, bare id 0) and
/// reports `Numeric` — a numeric reply is accepted whatever the request
/// codec is.
#[test]
fn reply_entry_accepts_numeric_pong() {
    let (response, codec) = decode_db_response(&[0x00]).expect("numeric pong decodes");
    assert!(matches!(response, DbResponse::Pong));
    assert_eq!(codec, BodyCodec::Numeric);
}

/// The reply entry accepts the numeric `tx_rolled_back` response and
/// reports `Numeric`. The bytes are `wire_encode` of the typed value; the
/// root is the one-entry map `{18: payload}` (fixmap header `81` followed
/// by the declaration index 18 of `TxRolledBack`).
#[test]
fn reply_entry_accepts_numeric_tx_rolled_back() {
    let value = DbResponse::TxRolledBack { tx_handle: 9 };
    let bytes = wire_encode(&value).expect("numeric tx_rolled_back");
    assert_eq!(bytes[0], 0x81, "one-entry numeric root map");
    assert_eq!(bytes[1], 18, "TxRolledBack declaration index");
    let (response, codec) = decode_db_response(&bytes).expect("numeric reply decodes");
    assert!(matches!(
        response,
        DbResponse::TxRolledBack { tx_handle: 9 }
    ));
    assert_eq!(codec, BodyCodec::Numeric);
}

/// Shared root reject vectors that apply to a reply: trailing bytes,
/// unknown identifier, second map entry, and the empty body. Every one is
/// an error — never a panic and never a decode under the other codec.
///
/// The numeric trailing-bytes vector is additionally checked against the
/// strict reply entry's own typed refusal (`error.rs` `refuse_decode`): the
/// whole-buffer scan refuses the body with "strict decode refused: <reason>"
/// before any typed decode, so the failure comes from the shared strict
/// entry — a Named fallback would produce a different `rmp_serde` message.
#[test]
fn reply_entry_rejects_shared_root_reject_vectors() {
    // numeric_vectors.json family `reject`:
    let rejects: [(&str, Vec<u8>); 4] = [
        ("reject-trailing-bytes", vec![0x00, 0xff]),
        ("reject-unknown-identifier", vec![0x81, 0x63, 0xc0]),
        ("reject-second-entry", vec![0x82, 0x00, 0xc0, 0x01, 0xc0]),
        ("empty body", Vec::new()),
    ];
    for (name, bytes) in rejects {
        let result = decode_db_response(&bytes);
        assert!(result.is_err(), "{name}: expected an error");
    }

    // Trailing bytes: the strict entry's typed refusal, exactly. The body
    // is a valid `00` prefix followed by a stray byte, so the whole-buffer
    // strictness check refuses it with the shared diagnostic.
    let err = match decode_db_response(&[0x00, 0xff]) {
        Err(crate::error::ClientError::Decode(e)) => e,
        other => panic!("expected ClientError::Decode, got {other:?}"),
    };
    let expected =
        "strict decode refused: malformed messagepack marker or trailing bytes".to_string();
    assert_eq!(
        err.to_string(),
        expected,
        "trailing bytes must surface the strict entry's typed refusal, not a Named fallback"
    );
}

/// The sniff-failure path is the shared strict boundary's verdict, verbatim:
/// the empty body is refused with the typed malformed-frame diagnostic (no
/// synthetic "body codec sniff failed" wrapper, no retry under the other
/// codec, no plain-decoder IO error).
#[test]
fn sniff_failure_preserves_strict_named_error() {
    let err = match decode_db_response(&[]) {
        Err(crate::error::ClientError::Decode(e)) => e,
        other => panic!("expected ClientError::Decode, got {other:?}"),
    };
    assert_eq!(
        err.to_string(),
        "strict decode refused: malformed messagepack marker or trailing bytes",
        "sniff-failure must surface the strict boundary's typed malformed-frame refusal"
    );
}
