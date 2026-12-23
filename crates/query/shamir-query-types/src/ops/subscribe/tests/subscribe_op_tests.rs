use shamir_types::types::value::QueryValue;

use crate::batch::BatchOp;
use crate::subscribe::{SubscribeOp, SubscriptionSource, UnsubscribeOp};
use crate::wire::codec::{wire_decode, wire_encode};
use crate::TableRef;

fn to_qv<T: serde::Serialize>(v: &T) -> QueryValue {
    let bytes = rmp_serde::to_vec_named(v).unwrap();
    rmp_serde::from_slice(&bytes).unwrap()
}

fn from_qv<T: serde::de::DeserializeOwned>(qv: QueryValue) -> T {
    let bytes = rmp_serde::to_vec_named(&qv).unwrap();
    rmp_serde::from_slice(&bytes).unwrap()
}

#[test]
fn subscribe_op_round_trip() {
    let op = SubscribeOp {
        incarnations: false,
        subscribe: vec![SubscriptionSource {
            table: TableRef::new("users"),
            filter: None,
            events: Default::default(),
        }],
        deliver: Default::default(),
        initial: true,
        from_version: Some(42),
    };
    let bytes = rmp_serde::to_vec_named(&op).unwrap();
    let back: SubscribeOp = rmp_serde::from_slice(&bytes).unwrap();
    assert_eq!(back, op);
}

#[test]
fn unsubscribe_op_round_trip() {
    let op = UnsubscribeOp { unsubscribe: 7 };
    let qv = to_qv(&op);
    assert_eq!(qv.get("unsubscribe").and_then(QueryValue::as_i64), Some(7));
    let back: UnsubscribeOp = from_qv(qv);
    assert_eq!(back, op);
}

/// Wire-form discriminator test: `BatchOp::Subscribe` rides as the
/// one-entry numeric map `{68: SubscribeOp}` — 68 is Subscribe's position
/// in the frozen `BatchOp` ops array (`wire-dictionary.json`;
/// `batch_op_tests.rs` pins `&numeric[..2] == &[0x81, index]`). Inner
/// `SubscribeOp` members are 0 subscribe, 1 deliver, 2 initial,
/// 3 from_version; all four present (`from_version` is `Some(42)`), so the
/// member map header is `84`. 21 bytes = `81 44` (2) + `84 00 91` (3) +
/// source `82 00 a5"users" 02 00` (10) + `01 00 02 c3 03 2a` (6).
#[test]
fn batch_op_subscribe_discriminator() {
    let op = BatchOp::Subscribe(SubscribeOp {
        incarnations: false,
        subscribe: vec![SubscriptionSource {
            table: TableRef::new("users"),
            filter: None,
            events: Default::default(),
        }],
        deliver: Default::default(),
        initial: true,
        from_version: Some(42),
    });
    let bytes = wire_encode(&op).unwrap();
    assert_eq!(
        bytes,
        [
            &[0x81u8, 0x44, 0x84, 0x00, 0x91][..],
            &[0x82, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x02, 0x00],
            &[0x01, 0x00, 0x02, 0xc3, 0x03, 0x2a],
        ]
        .concat()
    );
    assert_eq!(bytes.len(), 21);
    let back: BatchOp = wire_decode(&bytes).unwrap();
    assert!(matches!(back, BatchOp::Subscribe(_)));
    assert_eq!(back, op);
}

/// The batch arm writes the opt-in too (`04 c3`), and reads it back.
#[test]
fn batch_op_subscribe_keeps_the_incarnations_opt_in() {
    let op = BatchOp::Subscribe(SubscribeOp {
        incarnations: true,
        subscribe: vec![],
        deliver: Default::default(),
        initial: false,
        from_version: None,
    });
    let bytes = wire_encode(&op).unwrap();
    assert_eq!(&bytes[bytes.len() - 2..], [0x04, 0xc3]);
    let back: BatchOp = wire_decode(&bytes).unwrap();
    assert_eq!(back, op);
}

#[test]
fn batch_op_unsubscribe_discriminator() {
    // Typed request DTO; numeric round-trip (the named surface is removed).
    let op = BatchOp::Unsubscribe(UnsubscribeOp { unsubscribe: 99 });
    let bytes = wire_encode(&op).unwrap();
    let back: BatchOp = wire_decode(&bytes).unwrap();
    assert!(matches!(back, BatchOp::Unsubscribe(_)));
    assert_eq!(back, op);
}

#[test]
fn subscribe_is_not_admin() {
    let op = BatchOp::Subscribe(SubscribeOp {
        incarnations: false,
        subscribe: vec![],
        deliver: Default::default(),
        initial: false,
        from_version: None,
    });
    assert!(!op.is_admin());
}

#[test]
fn unsubscribe_is_not_admin() {
    let op = BatchOp::Unsubscribe(UnsubscribeOp { unsubscribe: 1 });
    assert!(!op.is_admin());
}
