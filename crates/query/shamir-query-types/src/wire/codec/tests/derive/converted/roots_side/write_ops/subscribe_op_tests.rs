use crate::filter::{FieldId, Filter, IdPath};
use crate::subscribe::{DeliverMode, EventMask, SubscribeOp, SubscriptionSource};
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{wire_decode, wire_encode};
use crate::TableRef;

fn filter_eq() -> Filter {
    Filter::Eq {
        field: crate::read::FieldTarget::Source(
            IdPath::new(vec![FieldId::new(2).unwrap()]).unwrap(),
        ),
        value: crate::filter::FilterValue::String("active".into()),
    }
}

/// Numeric `SubscriptionSource {table: "users", events: All(0)}` — field ids
/// 0 table, 2 events, 4 filter; reserved members 1 and 3 are forbidden.
/// 10 bytes; recount 1: 1 header + (1 + 6) + (1 + 1) = 10; recount 2:
/// 82 (1) + [00 + a5"users" = 7] + [02 + 00 = 2] = 10 entries.
const SOURCE_ALL: &[u8] = &[0x82, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x02, 0x00];

/// The other two `EventMask` unit variants at the same member: Put(1),
/// Delete(2). 10 bytes each (recount: same shape, different bare id).
const SOURCE_PUT: &[u8] = &[0x82, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x02, 0x01];
const SOURCE_DELETE: &[u8] = &[0x82, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x02, 0x02];

/// The optional `filter` at member 4: {0 table, 2 events, 4 filter: a numeric
/// Filter Eq golden with Source path [FieldId(2)].
/// 27 bytes; recount 1: 1 header + 7 (id0) + 2 (id2) + 17 (id4 + golden) = 27.
const SOURCE_FILTER: &[u8] = &[
    0x83, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x02, 0x00, 0x04, 0x81, 0x00, 0x82, 0x00, 0x91,
    0x02, 0x01, 0x81, 0x05, 0xa6, b'a', b'c', b't', b'i', b'v', b'e',
];

fn source() -> SubscriptionSource {
    SubscriptionSource {
        table: TableRef::new("users"),
        filter: None,
        events: EventMask::All,
    }
}

fn subscribe_min() -> SubscribeOp {
    SubscribeOp {
        incarnations: false,
        subscribe: vec![source()],
        deliver: DeliverMode::Records,
        initial: false,
        from_version: None,
    }
}

#[test]
fn subscribe_op_exact_numeric_bytes_cover_defaults_and_holes() {
    // Minimal: {0 subscribe, 1 deliver: Records(0), 2 initial: false} —
    // deliver and initial have `default` but NO skip attr, so they are
    // ALWAYS written; from_version is the skip-None hole. Field ids
    // {0, 1, 2} -> fixmap 0x83.
    // 17 bytes; recount 1: 1 header + (1 + 1 + 10) + 2 + 2 = 17; recount 2:
    // 83 + [00 + 91 + SOURCE_ALL = 12] + [01 + 00 = 2] + [02 + c2 = 2].
    let frame = wire_encode(&subscribe_min()).unwrap();
    assert_eq!(
        frame,
        [
            &[0x83u8, 0x00, 0x91][..],
            SOURCE_ALL,
            &[0x01, 0x00, 0x02, 0xc2][..]
        ]
        .concat()
    );
    assert_eq!(frame.len(), 17);
    assert_eq!(wire_decode::<SubscribeOp>(&frame).unwrap(), subscribe_min());

    // The from_version hole filled: {0, 1, 2, 3} -> fixmap 0x84.
    // 19 bytes; recount 1: 1 + 12 + 2 + 2 + (1 + 1) = 19; recount 2:
    // 84 + [00 + 91 + SOURCE_ALL = 12] + [01 00] + [02 c2] + [03 + 05 = 2].
    let full = SubscribeOp {
        incarnations: false,
        from_version: Some(5),
        ..subscribe_min()
    };
    let full_frame = wire_encode(&full).unwrap();
    assert_eq!(
        full_frame,
        [
            &[0x84u8, 0x00, 0x91][..],
            SOURCE_ALL,
            &[0x01, 0x00, 0x02, 0xc2, 0x03, 0x05][..]
        ]
        .concat()
    );
    assert_eq!(full_frame.len(), 19);
    assert_eq!(wire_decode::<SubscribeOp>(&full_frame).unwrap(), full);

    // Asking for incarnations adds id 4 (`04 c3`); false is the hole above.
    let asks = SubscribeOp {
        incarnations: true,
        ..subscribe_min()
    };
    let asks_frame = wire_encode(&asks).unwrap();
    assert_eq!(
        asks_frame,
        [
            &[0x84u8, 0x00, 0x91][..],
            SOURCE_ALL,
            &[0x01, 0x00, 0x02, 0xc2, 0x04, 0xc3][..]
        ]
        .concat()
    );
    assert_eq!(wire_decode::<SubscribeOp>(&asks_frame).unwrap(), asks);

    // Every EventMask variant at the nested member + Keys/true.
    // 17 bytes; recount: same shape as the minimal frame with [02 01] inside
    // the source and [01 01] deliver/initial.
    let put = SubscribeOp {
        incarnations: false,
        subscribe: vec![SubscriptionSource {
            table: TableRef::new("users"),
            filter: None,
            events: EventMask::Put,
        }],
        deliver: DeliverMode::Keys,
        initial: true,
        from_version: None,
    };
    let put_frame = wire_encode(&put).unwrap();
    assert_eq!(
        put_frame,
        [
            &[0x83u8, 0x00, 0x91][..],
            SOURCE_PUT,
            &[0x01, 0x01, 0x02, 0xc3][..]
        ]
        .concat()
    );
    assert_eq!(put_frame.len(), 17);
    assert_eq!(wire_decode::<SubscribeOp>(&put_frame).unwrap(), put);
    assert_eq!(wire_encode(&source_events_delete()).unwrap(), SOURCE_DELETE);
    assert_eq!(
        wire_decode::<SubscriptionSource>(SOURCE_DELETE).unwrap(),
        source_events_delete()
    );

    // The filter at member 4: 33-byte source.
    let filtered = SubscriptionSource {
        filter: Some(filter_eq()),
        ..source()
    };
    assert_eq!(wire_encode(&filtered).unwrap(), SOURCE_FILTER);
    assert_eq!(SOURCE_FILTER.len(), 27);
    assert_eq!(
        wire_decode::<SubscriptionSource>(SOURCE_FILTER).unwrap(),
        filtered
    );

    // DeliverMode::Batch inside `deliver` is pinned at the DeliverMode root
    // by deliver_mode_tests.rs (around the existing execute FRAME C golden);
    // DeliverMode::Call remains deliberately unpinned there (no existing
    // exact CallOp golden supplies that payload), so it is not duplicated
    // here either.
}

#[test]
fn subscribe_op_decodes_omitted_default_members_and_re_encodes_them() {
    // Input: only the REQUIRED `subscribe` vector — `deliver` (id 1) and
    // `initial` (id 2) are omitted (ops/subscribe/subscribe_op.rs lines
    // 12-16: both `#[serde(default)]`, no skip attr). The numeric form is
    // 81 00 91 SOURCE_ALL = 13 bytes (recount 1: 1 header + 12 = 13;
    // recount 2: [00 + 91 + SOURCE_ALL = 12]).
    let mut input = vec![0x81u8, 0x00, 0x91];
    input.extend_from_slice(SOURCE_ALL);
    assert_eq!(input.len(), 13);
    let decoded = wire_decode::<SubscribeOp>(&input).unwrap();
    assert_eq!(decoded.subscribe, vec![source()]);
    assert_eq!(decoded.deliver, DeliverMode::Records);
    assert!(!decoded.initial);
    assert_eq!(decoded.from_version, None);
    // Canonical re-encode: `deliver` and `initial` have NO skip attr, so
    // their defaults (Records(0) / false) are ALWAYS written:
    // 83 00 91 SOURCE_ALL 01 00 02 c2 = 17 bytes (recount 1: 1 + 12 + 2 + 2
    // = 17; recount 2: [00 + 91 + SOURCE_ALL = 12] + [01 + 00 = 2]
    // + [02 + c2 = 2]).
    let canonical = [
        &[0x83u8, 0x00, 0x91][..],
        SOURCE_ALL,
        &[0x01, 0x00, 0x02, 0xc2][..],
    ]
    .concat();
    assert_eq!(wire_encode(&decoded).unwrap(), canonical);
    assert_eq!(canonical.len(), 17);
}

fn source_events_delete() -> SubscriptionSource {
    SubscriptionSource {
        table: TableRef::new("users"),
        filter: None,
        events: EventMask::Delete,
    }
}

#[test]
fn subscribe_op_from_version_u64_width_boundaries() {
    // Frame shape: {0 subscribe, 1 deliver, 2 initial, 3 from_version}.
    // Each encoding is hand-derived: positive fixint 0x00..0x7f (1 byte),
    // uint8 0xcc (2), uint16 0xcd (3), uint32 0xce (5), uint64 0xcf (9).
    let cases: [(u64, &[u8]); 10] = [
        (0, &[0x00]),
        (127, &[0x7f]),
        (128, &[0xcc, 0x80]),
        (255, &[0xcc, 0xff]),
        (256, &[0xcd, 0x01, 0x00]),
        (65535, &[0xcd, 0xff, 0xff]),
        (65536, &[0xce, 0x00, 0x01, 0x00, 0x00]),
        (4294967295, &[0xce, 0xff, 0xff, 0xff, 0xff]),
        (
            4294967296,
            &[0xcf, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00],
        ),
        (
            u64::MAX,
            &[0xcf, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff],
        ),
    ];
    assert_eq!(cases.len(), 10);
    for (version, encoding) in cases {
        let value = SubscribeOp {
            incarnations: false,
            from_version: Some(version),
            ..subscribe_min()
        };
        let golden = [
            &[0x84u8, 0x00, 0x91][..],
            SOURCE_ALL,
            &[0x01, 0x00, 0x02, 0xc2, 0x03][..],
            encoding,
        ]
        .concat();
        assert_eq!(wire_encode(&value).unwrap(), golden);
        assert_eq!(wire_decode::<SubscribeOp>(&golden).unwrap(), value);
    }
}

fn assert_rejected(bytes: &[u8], expected: Expected) {
    let error = wire_decode::<SubscribeOp>(bytes).expect_err("invalid frame unexpectedly decoded");
    assert!(
        typed_error_contract::matches(&error, expected),
        "{bytes:02x?} gave {error:?}, expected {expected:?}"
    );
}

#[test]
fn subscribe_op_rejects_frames_with_derived_decode_classes() {
    // Unknown member: declared ids are 0 subscribe, 1 deliver, 2 initial,
    // 3 from_version — id 4 is UNDECLARED -> Decode. The frame carries the
    // COMPLETE valid `subscribe` vector (id 0) and only appends the
    // undeclared {4: nil} pair (header grows 0x81 -> 0x82):
    // 82 00 91 SOURCE_ALL 04 c0 = 15 bytes.
    let mut unknown = vec![0x82, 0x00, 0x91];
    unknown.extend_from_slice(SOURCE_ALL);
    unknown.extend_from_slice(&[0x04, 0xc0]);
    assert_eq!(unknown.len(), 15);
    assert_rejected(&unknown, Expected::Decode);
    // Wrong member type: string where the from_version u64 (id 3) lives,
    // AFTER the valid subscribe vector (id 0) -> Decode. 16 bytes:
    // 82 00 91 SOURCE_ALL 03 a1"x".
    let mut wrong_version = vec![0x82, 0x00, 0x91];
    wrong_version.extend_from_slice(SOURCE_ALL);
    wrong_version.extend_from_slice(&[0x03, 0xa1, b'x']);
    assert_eq!(wrong_version.len(), 16);
    assert_rejected(&wrong_version, Expected::Decode);
    // Trailing bytes -> Decode.
    let mut trailing = wire_encode(&subscribe_min()).unwrap();
    trailing.push(0xff);
    assert_rejected(&trailing, Expected::Decode);
    // A scalar where the struct map is expected -> Decode.
    assert_rejected(&[0xc0], Expected::Decode);
}
