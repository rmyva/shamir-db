//! Refusal oracles for the retired named payload surface: the named body
//! codec was removed on the field-id wire (design §A1 removal register —
//! subscription emitters ship typed numeric roles only; §A16 data BIN
//! carries the tagged `SubscriptionData` root). Each oracle asserts the
//! builders REFUSE the named codec instead of silently emitting named
//! bytes; the equal-strength numeric byte oracles live in
//! `payload_numeric_tests`.

use bytes::Bytes;
use shamir_query_types::wire::preflight::BodyCodec;
use shamir_tx::ChangeOp;

use crate::subscriptions::payload::{make_event_data, make_keys_data};

fn put_change() -> shamir_tx::changefeed::RecordChange {
    let key = rmp_serde::encode::to_vec("k").unwrap();
    shamir_tx::changefeed::RecordChange {
        table: "users".into(),
        key: Bytes::from(key),
        op: ChangeOp::Put,
        value: None,
    }
}

#[test]
fn event_data_named_codec_is_refused_with_value() {
    let change = put_change();
    let value = shamir_db::types::value::QueryValue::Int(42);
    let built = make_event_data(&change, Some(&value), None, 7, 0, BodyCodec::Named);
    assert!(
        built.is_err(),
        "the named body codec is removed; encoding must be refused"
    );
}

#[test]
fn event_data_named_codec_is_refused_without_value() {
    let change = put_change();
    let built = make_event_data(&change, None, None, 3, 0, BodyCodec::Named);
    assert!(
        built.is_err(),
        "the named body codec is removed; encoding must be refused"
    );
}

#[test]
fn keys_data_named_codec_is_refused() {
    let key = rmp_serde::encode::to_vec("k").unwrap();
    let built = make_keys_data("users", &ChangeOp::Delete, &key, 9, 0, BodyCodec::Named);
    assert!(
        built.is_err(),
        "the named body codec is removed; encoding must be refused"
    );
}

#[test]
fn keys_data_named_codec_is_refused_for_unparseable_key() {
    // 0xc1 is the one MessagePack marker that is never used, so it cannot parse.
    let key = [0xc1];
    let built = make_keys_data("users", &ChangeOp::Put, &key, 1, 0, BodyCodec::Named);
    assert!(
        built.is_err(),
        "the named body codec is removed; encoding must be refused"
    );
}
