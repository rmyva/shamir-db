//! Frozen byte oracles for the outer `SubscriptionPush` root.
//!
//! Literals from report 451 §2 rows "Outer Event, Gap, SlowConsumer,
//! Ready, Closed" and "Routing-width oracle". Every vector decodes
//! against the reader's typed fields AND re-encodes byte-exact.

use crate::ops::subscription_wire::error::SubscriptionWireError;
use crate::ops::subscription_wire::{decode_push, encode_push, PushKind, SubscriptionPush};

/// §2 Event sub1 seq2 data bin[01 02 03].
const EVENT_HEX: &str = "8400000101020203c403010203";
/// §2 Gap sub1 seq100 gap_at50.
const GAP_HEX: &str = "840001010102640432";
/// §2 SlowConsumer sub1 seq2.
const SLOW_CONSUMER_HEX: &str = "83000201010202";
/// §2 Ready sub1 seq2.
const READY_HEX: &str = "83000301010202";
/// §2 Closed sub1 seq2.
const CLOSED_HEX: &str = "83000401010202";
/// §2 Gap without `gap_at` (unknown position).
const GAP_NO_POSITION_HEX: &str = "83000101010264";
/// §2 Closed immediately following a Gap with the SAME seq 100.
const CLOSED_SAME_SEQ_HEX: &str = "83000401010264";
/// §2 routing-width oracle: Ready on sub 2^53+1 with seq u64::MAX.
const ROUTING_WIDTH_HEX: &str = "83000301cf002000000000000102cfffffffffffffffff";
/// §2 wider-marker acceptance: kind id 3 via uint8 `cc` (input is NOT
/// required to be shortest).
const READY_WIDE_MARKER_HEX: &str = "83cc000301010202";

fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("test hex literal"))
        .collect()
}

/// The five kinds decode with their typed fields and re-encode
/// byte-exact (declaration order: Event 0, Gap 1, SlowConsumer 2,
/// Ready 3, Closed 4).
#[test]
fn five_kinds_decode_and_reencode() {
    let push = decode_push(&hex(EVENT_HEX)).expect("event");
    assert_eq!(push, SubscriptionPush::event(1, 2, vec![1, 2, 3]));
    assert_eq!(push.data.as_deref(), Some(&[1u8, 2, 3][..]));

    let push = decode_push(&hex(GAP_HEX)).expect("gap");
    assert_eq!(push, SubscriptionPush::gap(1, 100, Some(50)));

    for (literal, kind) in [
        (SLOW_CONSUMER_HEX, PushKind::SlowConsumer),
        (READY_HEX, PushKind::Ready),
        (CLOSED_HEX, PushKind::Closed),
    ] {
        let push = decode_push(&hex(literal))
            .unwrap_or_else(|error| panic!("{}: {error:?}", kind_debug(kind)));
        assert_eq!(push, SubscriptionPush::control(kind, 1, 2));
        assert_eq!(encode_push(&push).expect("encode"), hex(literal));
    }
}

/// Gap position is optional: absent decodes to `None` (unknown
/// position) and a same-seq Gap→Closed pair keeps both frames.
#[test]
fn gap_position_is_optional() {
    let push = decode_push(&hex(GAP_NO_POSITION_HEX)).expect("gap");
    assert_eq!(push, SubscriptionPush::gap(1, 100, None));
    assert_eq!(
        encode_push(&push).expect("encode"),
        hex(GAP_NO_POSITION_HEX)
    );
    let closed = decode_push(&hex(CLOSED_SAME_SEQ_HEX)).expect("closed");
    assert_eq!(closed.seq, push.seq);
}

/// §2 routing-width oracle: sub 2^53+1 (past the JS Number boundary)
/// and seq u64::MAX survive as exact u64 values, encoded with `cf`.
#[test]
fn routing_width_oracle() {
    let push = decode_push(&hex(ROUTING_WIDTH_HEX)).expect("routing width");
    assert_eq!(push.kind, PushKind::Ready);
    assert_eq!(push.sub, (1u64 << 53) + 1);
    assert_eq!(push.seq, u64::MAX);
    assert_eq!(encode_push(&push).expect("encode"), hex(ROUTING_WIDTH_HEX));
}

/// A legally wider unsigned kind marker is accepted (no shortest-form
/// requirement on input).
#[test]
fn wider_unsigned_markers_are_accepted() {
    let push = decode_push(&hex(READY_WIDE_MARKER_HEX)).expect("ready");
    assert_eq!(push.kind, PushKind::Ready);
    assert_eq!(push.sub, 1);
    assert_eq!(push.seq, 2);
}

/// Canonical encoding of a two-layer Event frame: `c4 13` + the exact
/// 19-byte SubscriptionData vector (see `data_tests`).
#[test]
fn two_layer_event_frame_encodes() {
    let mut bin = hex("81008500a57573657273010002a16b032a0407");
    let push = SubscriptionPush::event(1, 2, bin.clone());
    let mut expected = hex("8400000101020203c413");
    expected.append(&mut bin);
    let actual = encode_push(&push).expect("encode");
    assert_eq!(
        actual, expected,
        "the data member must ride as a bin (c4 13 + payload), frame = {:02x?}",
        actual
    );
    assert_eq!(
        decode_push(&expected).expect("decode"),
        push,
        "decoded push fields must round-trip, frame = {:02x?}",
        expected
    );
}

/// The raw preflight boundary: an Event push whose member-3 `data` is a
/// raw bin8 decodes through `decode_push`, while the SAME payload carried
/// as an invalid-UTF-8 str8 (`0xd9` header) is refused with a fixed
/// `InvalidShape` refusal (marker provenance is only provable at the raw
/// layer: rmp-serde routes an invalid-UTF-8 STR to the same bytes callback
/// as a genuine BIN).
#[test]
fn push_data_must_be_a_raw_bin() {
    let positive = hex("8400000101020203c403010203");
    let push = decode_push(&positive).expect("raw bin8 data");
    assert_eq!(push, SubscriptionPush::event(1, 2, vec![1, 2, 3]));

    let negative = hex("8400000101020203d9030102ff");
    let error = decode_push(&negative).expect_err("str data must refuse");
    assert_eq!(
        error,
        SubscriptionWireError::InvalidShape("push data must be a raw bin")
    );
}

fn kind_debug(kind: PushKind) -> &'static str {
    match kind {
        PushKind::Event => "event",
        PushKind::Gap => "gap",
        PushKind::SlowConsumer => "slow consumer",
        PushKind::Ready => "ready",
        PushKind::Closed => "closed",
    }
}
