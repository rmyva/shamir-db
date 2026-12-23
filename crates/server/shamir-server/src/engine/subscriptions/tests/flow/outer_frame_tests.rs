//! Byte oracles for the numeric-only outer frame encoder (`encode_outer_frame`)
//! across all five kinds. Numeric frames equal the frozen `SubscriptionPush`
//! vectors (report 451 §1), and repeated encodes are identical.

use shamir_connect::common::push_envelope::PushKind as ConnectPushKind;
use shamir_query_types::subscription_wire::{decode_push, PushKind};

use crate::subscriptions::push::encode_outer_frame;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn numeric_event_matches_frozen_vector() {
    let frame = encode_outer_frame(ConnectPushKind::Event, 1, 2, Some(&[1, 2, 3]), None)
        .expect("numeric event encode");
    assert_eq!(hex(&frame), "8400000101020203c403010203");
    let push = decode_push(&frame).unwrap();
    assert_eq!(push.kind, PushKind::Event);
    assert_eq!(push.sub, 1);
    assert_eq!(push.seq, 2);
    assert_eq!(push.data.as_deref(), Some(&[1u8, 2, 3][..]));
    assert_eq!(push.gap_at, None);
}

#[test]
fn numeric_gap_and_controls_match_frozen_vectors() {
    let gap_at = encode_outer_frame(ConnectPushKind::Gap, 1, 100, None, Some(50))
        .expect("numeric gap encode");
    assert_eq!(hex(&gap_at), "840001010102640432");
    let gap_unknown =
        encode_outer_frame(ConnectPushKind::Gap, 1, 100, None, None).expect("numeric gap encode");
    assert_eq!(hex(&gap_unknown), "83000101010264");
    for (kind, expected) in [
        (ConnectPushKind::SlowConsumer, "83000201010202"),
        (ConnectPushKind::Ready, "83000301010202"),
        (ConnectPushKind::Closed, "83000401010202"),
    ] {
        let frame =
            encode_outer_frame(kind.clone(), 1, 2, None, None).expect("numeric control encode");
        assert_eq!(hex(&frame), expected, "{kind:?}");
        let push = decode_push(&frame).unwrap();
        assert_eq!(push.data, None);
        assert_eq!(push.gap_at, None);
    }
}

#[test]
fn repeated_encodes_of_one_frame_are_identical() {
    let first = encode_outer_frame(ConnectPushKind::Event, 7, 3, Some(&[9, 8]), None)
        .expect("numeric event encode");
    let second = encode_outer_frame(ConnectPushKind::Event, 7, 3, Some(&[9, 8]), None)
        .expect("numeric event encode");
    assert_eq!(first, second, "accepted-retry bytes must be identical");
    let closed_first = encode_outer_frame(ConnectPushKind::Closed, 7, 3, None, None)
        .expect("numeric control encode");
    let closed_second = encode_outer_frame(ConnectPushKind::Closed, 7, 3, None, None)
        .expect("numeric control encode");
    assert_eq!(closed_first, closed_second);
}
