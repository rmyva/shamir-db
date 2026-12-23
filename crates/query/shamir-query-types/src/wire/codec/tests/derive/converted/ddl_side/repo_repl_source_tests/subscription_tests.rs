//! Numeric wire oracles for `SubAction`, `AlterSubscriptionOp`,
//! `EventMask` and `SubscriptionSource` (`src/admin/types/repl/repl_ops.rs`
//! and `src/ops/subscribe/{event_mask,source}.rs`; all plain derived serde,
//! verdict `indexed`).
//!
//! `SubAction` is an externally tagged `snake_case` enum: a unit variant
//! encodes as the bare declaration-index u64, the `SetProfile(String)`
//! NEWTYPE variant as the one-entry map `{2: "profile"}` — serde derives a
//! newtype variant (NOT a tuple variant), and
//! `IndexedKeys::serialize_newtype_variant` (`indexed_keys.rs:297-306`)
//! serializes the inner value directly, with no array wrapper (unlike
//! `serialize_tuple_variant`, `:308-319`; confirmed by the `At::Version`
//! newtype oracle in `converted/read_side/clause/at_tests.rs:13-24`).
//! `EventMask`: 0=All, 1=Put, 2=Delete (same unit-enum rule).
//! `AlterSubscriptionOp`: 0=alter_subscription, 1=action.
//! `SubscriptionSource`: 0=table (`TableRef`, whose wire form is a plain
//! string or a 2-element array — pinned by
//! `converted/batch_side/table_ref_tests.rs`), 2=events (defaulted when absent),
//! 4=filter (optional and omitted when `None`); members 1 and 3 are forbidden.
//! Its custom numeric codec is pinned below.
//! INTEGER WIDTHS: N/A — none of these four types declares a serialized
//! numeric integer field (all enum payloads are unit variants or strings,
//! all struct fields are strings, `TableRef`, `Option<Filter>` or enums).

use crate::admin::{AlterSubscriptionOp, SubAction};
use crate::read::filter::{FieldId, Filter, IdPath};
use crate::subscribe::{EventMask, SubscriptionSource};
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{wire_decode, wire_encode};

// 1 byte; recount 1: bare unit id 0; recount 2: 1.
const SUB_ACTION_PAUSE: &[u8] = &[0x00];
// 1 byte; recount 1: bare unit id 1; recount 2: 1.
const SUB_ACTION_RESUME: &[u8] = &[0x01];
// 4 bytes; recount 1: 1 (fixmap1) + 1 (id 2) + 2 (a1+1 string payload —
// newtype variant, inner value serialized directly, NO array wrapper);
// recount 2: 1+1+2=4.
const SUB_ACTION_SET_PROFILE: &[u8] = &[0x81, 0x02, 0xa1, b'p'];

// 1 byte each; recount 1: bare unit ids 0/1/2; recount 2: 1 each.
const EVENT_MASK_ALL: &[u8] = &[0x00];
const EVENT_MASK_PUT: &[u8] = &[0x01];
const EVENT_MASK_DELETE: &[u8] = &[0x02];

// 6 bytes; recount 1: 1 header + 3 (id0: a1+1) + 2 (id1: bare unit id 0);
// recount 2: 1+3+2=6.
const ALTER_SUB_PAUSE: &[u8] = &[0x82, 0x00, 0xa1, b's', 0x01, 0x00];
// 6 bytes; recount 1: same shape, action id 1 (Resume); recount 2: 1+3+2=6.
const ALTER_SUB_RESUME: &[u8] = &[0x82, 0x00, 0xa1, b's', 0x01, 0x01];
// 9 bytes; recount 1: 1 header + 3 (id0) + 5 (id1: {2: "p"} — newtype
// payload is the bare string, no array); recount 2: 1+3+5=9.
const ALTER_SUB_SET_PROFILE: &[u8] = &[0x82, 0x00, 0xa1, b's', 0x01, 0x81, 0x02, 0xa1, b'p'];

/// 10 bytes; recount 1: 1 header + 7 (id0) + 2 (id2); recount 2: 1+7+2=10.
const SOURCE_MINIMAL: &[u8] = &[0x82, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x02, 0x00];
// 10 bytes; recount 1: same as SOURCE_MINIMAL with id2 = bare unit id 1;
// recount 2: 1+7+2=10.
const SOURCE_EVENTS_PUT: &[u8] = &[0x82, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x02, 0x01];

// 23 bytes; recount 1: 1 header + 7 (id0) + 2 (id2) + 13 (id4: the Filter::Eq
// golden with source path [17] — FieldId 17 encodes as 0x11);
// recount 2: 1+7+2+13=23.
const SOURCE_WITH_FILTER: &[u8] = &[
    0x83, //
    0x00, 0xa5, b'u', b's', b'e', b'r', b's', //
    0x02, 0x00, //
    0x04, 0x81, 0x00, 0x82, 0x00, 0x91, 0x11, 0x01, 0x81, 0x05, 0xa1, b'y', //
];

#[test]
fn sub_action_variants_have_exact_numeric_bytes() {
    let cases: [(SubAction, &[u8]); 3] = [
        (SubAction::Pause, SUB_ACTION_PAUSE),
        (SubAction::Resume, SUB_ACTION_RESUME),
        (SubAction::SetProfile("p".into()), SUB_ACTION_SET_PROFILE),
    ];
    assert_eq!(cases.len(), 3);
    for (value, golden) in cases {
        assert_eq!(wire_encode(&value).unwrap(), golden, "{golden:02x?}");
        assert_eq!(wire_decode::<SubAction>(golden).unwrap(), value);
    }
}

#[test]
fn event_mask_variants_have_exact_numeric_bytes() {
    let cases: [(EventMask, &[u8]); 3] = [
        (EventMask::All, EVENT_MASK_ALL),
        (EventMask::Put, EVENT_MASK_PUT),
        (EventMask::Delete, EVENT_MASK_DELETE),
    ];
    assert_eq!(cases.len(), 3);
    for (value, golden) in cases {
        assert_eq!(wire_encode(&value).unwrap(), golden, "{golden:02x?}");
        assert_eq!(wire_decode::<EventMask>(golden).unwrap(), value);
    }
    // Decode default: a SubscriptionSource without id 2 fills EventMask::All.
    let source_only_table: &[u8] = &[0x81, 0x00, 0xa5, b'u', b's', b'e', b'r', b's'];
    let decoded = wire_decode::<SubscriptionSource>(source_only_table).unwrap();
    assert_eq!(decoded.events, EventMask::All);
    assert_eq!(wire_encode(&decoded).unwrap(), SOURCE_MINIMAL);
}

/// EventMask rejection frames, classes derived from the real plain-serde
/// decode path (`StrictIds::deserialize_identifier` in
/// `wire/codec/strict_ids.rs:41-89` rejects string/signed/bytes identifiers
/// with "StrictIds: identifier rejected: …" messages, which
/// `wire/codec/entry.rs:63-96` maps to `InvalidIdentifier`; unknown variant
/// indices, map-shape and rmp-serde payload failures stay `Decode`).
/// BARE PAYLOAD ID: N/A — EventMask has ONLY unit variants, so a bare
/// in-range id (0x00/0x01/0x02) is the legitimate encoding and an
/// out-of-range bare id is covered by the unknown-index case below; there
/// is no payload variant whose id could appear bare.
#[test]
fn event_mask_rejects_plain_serde_decode_classes() {
    let assert_mask_error = |bytes: &[u8], expected: Expected| {
        let error = wire_decode::<EventMask>(bytes).expect_err("unexpectedly decoded");
        assert!(
            typed_error_contract::matches(&error, expected),
            "{bytes:02x?} gave {error:?}, expected {expected:?}"
        );
    };
    // String identifier at the enum position.
    assert_mask_error(&[0x81, 0xa1, b'x', 0xc0], Expected::InvalidIdentifier);
    // Signed identifier at the enum position.
    assert_mask_error(&[0x81, 0xd0, 0x00, 0xc0], Expected::InvalidIdentifier);
    // Bare unknown unsigned id (declared ids are 0..=2).
    assert_mask_error(&[0x03], Expected::Decode);
    // Unknown unsigned variant index inside a one-entry map.
    assert_mask_error(&[0x81, 0x03, 0xc0], Expected::Decode);
    // Empty enum map.
    assert_mask_error(&[0x80], Expected::Decode);
    // Second enum-map entry.
    assert_mask_error(&[0x82, 0x00, 0xc0, 0x01, 0xc0], Expected::Decode);
    // Bare valid id followed by junk → trailing bytes.
    assert_mask_error(&[0x00, 0xff], Expected::Decode);
}

#[test]
fn alter_subscription_op_has_exact_numeric_bytes() {
    let cases: [(AlterSubscriptionOp, &[u8]); 3] = [
        (
            AlterSubscriptionOp {
                alter_subscription: "s".into(),
                action: SubAction::Pause,
            },
            ALTER_SUB_PAUSE,
        ),
        (
            AlterSubscriptionOp {
                action: SubAction::Resume,
                ..AlterSubscriptionOp {
                    alter_subscription: "s".into(),
                    action: SubAction::Pause,
                }
            },
            ALTER_SUB_RESUME,
        ),
        (
            AlterSubscriptionOp {
                action: SubAction::SetProfile("p".into()),
                ..AlterSubscriptionOp {
                    alter_subscription: "s".into(),
                    action: SubAction::Pause,
                }
            },
            ALTER_SUB_SET_PROFILE,
        ),
    ];
    assert_eq!(cases.len(), 3);
    for (value, golden) in cases {
        assert_eq!(wire_encode(&value).unwrap(), golden, "{golden:02x?}");
        assert_eq!(wire_decode::<AlterSubscriptionOp>(golden).unwrap(), value);
    }
}

#[test]
fn subscription_source_has_exact_numeric_bytes() {
    let minimal = SubscriptionSource {
        table: crate::TableRef::new("users"),
        filter: None,
        events: EventMask::All,
    };
    assert_eq!(wire_encode(&minimal).unwrap(), SOURCE_MINIMAL);
    assert_eq!(
        wire_decode::<SubscriptionSource>(SOURCE_MINIMAL).unwrap(),
        minimal
    );

    let with_filter = SubscriptionSource {
        filter: Some(Filter::Eq {
            field: crate::read::FieldTarget::Source(
                IdPath::new(vec![FieldId::new(17).unwrap()]).unwrap(),
            ),
            value: crate::read::filter::FilterValue::String("y".into()),
        }),
        ..minimal.clone()
    };
    assert_eq!(wire_encode(&with_filter).unwrap(), SOURCE_WITH_FILTER);
    assert_eq!(
        wire_decode::<SubscriptionSource>(SOURCE_WITH_FILTER).unwrap(),
        with_filter
    );

    let put = SubscriptionSource {
        events: EventMask::Put,
        ..minimal.clone()
    };
    assert_eq!(wire_encode(&put).unwrap(), SOURCE_EVENTS_PUT);
    assert_eq!(
        wire_decode::<SubscriptionSource>(SOURCE_EVENTS_PUT).unwrap(),
        put
    );
}

/// The field-bearing named legacy frame (string member keys) is refused by the
/// numeric wire decoder as `InvalidIdentifier`; the string segment inside the
/// filter path sequence reaches `FieldId`, which accepts no strings in wire
/// mode, so that decode fails as `Decode(Syntax(_))`. Generic
/// `rmp_serde::to_vec_named` refusals are NOT asserted: local named
/// serialization of these values is allowed and not on the numeric contract.
#[test]
fn subscription_types_named_forms_refuse_numeric_nested_source_paths() {
    // Named legacy frame: string member keys ("alter_subscription", "action")
    // at a numeric-map position. The 18-character key uses the fixstr
    // marker 0xb2 (string map key), never the array marker 0x92.
    let named_alter = [
        0x82, 0xb2, b'a', b'l', b't', b'e', b'r', b'_', b's', b'u', b'b', b's', b'c', b'r', b'i',
        b'p', b't', b'i', b'o', b'n', 0xa1, b's', 0xa6, b'a', b'c', b't', b'i', b'o', b'n', 0x00,
    ];
    let error = wire_decode::<AlterSubscriptionOp>(&named_alter).unwrap_err();
    assert!(
        typed_error_contract::matches(&error, Expected::InvalidIdentifier),
        "{error:?}"
    );

    // Numeric keys, but the filter path sequence carries a string segment.
    let named_source = [
        0x83, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x02, 0x01, 0x04, 0x81, 0x00, 0x82, 0x00,
        0x91, 0xa1, b'x', 0x01, 0x81, 0x05, 0xa1, b'y',
    ];
    let error = wire_decode::<SubscriptionSource>(&named_source).unwrap_err();
    assert!(
        matches!(
            error,
            crate::wire::codec::StrictIdsError::Decode(rmp_serde::decode::Error::Syntax(_))
        ),
        "{error:?}"
    );
}

fn assert_sub_action_rejected(bytes: &[u8], expected: Expected) {
    let error = wire_decode::<SubAction>(bytes).expect_err("unexpectedly decoded");
    assert!(
        typed_error_contract::matches(&error, expected),
        "{bytes:02x?} gave {error:?}, expected {expected:?}"
    );
}

#[test]
fn sub_action_rejects_plain_serde_decode_classes() {
    // String identifier at the enum position.
    assert_sub_action_rejected(&[0x81, 0xa1, b'x', 0xc0], Expected::InvalidIdentifier);
    // Signed identifier at the enum position.
    assert_sub_action_rejected(&[0x81, 0xd0, 0x00, 0xc0], Expected::InvalidIdentifier);
    // Unknown unsigned variant index (declared ids are 0..=2).
    assert_sub_action_rejected(&[0x81, 0x03, 0xc0], Expected::Decode);
    // Empty enum map.
    assert_sub_action_rejected(&[0x80], Expected::Decode);
    // Bare PAYLOAD-variant id: index 2 (SetProfile) without its map/array
    // payload. rmp-serde's enum decode reads a bare integer only as a UNIT
    // variant; reading the tuple payload of id 2 from the exhausted input
    // fails inside rmp-serde's decoder (the StrictIds adapters add no
    // class of their own here).
    assert_sub_action_rejected(&[0x02], Expected::Decode);
    // Second enum-map entry.
    assert_sub_action_rejected(&[0x82, 0x00, 0xc0, 0x01, 0xc0], Expected::Decode);
    // Bare index followed by junk → trailing bytes.
    assert_sub_action_rejected(&[0x00, 0xff], Expected::Decode);
}

#[test]
fn alter_subscription_op_rejects_plain_serde_decode_classes() {
    let decode = |bytes: &[u8]| {
        let error = wire_decode::<AlterSubscriptionOp>(bytes).unwrap_err();
        assert!(
            typed_error_contract::matches(&error, Expected::Decode),
            "{error:?}"
        );
    };
    // Undeclared member id 2 (declared ids are 0..=1): a COMPLETE
    // otherwise-valid frame — required id0 string "s" plus a valid unit
    // SubAction id1 (Resume = bare index 0x01) — plus the next undeclared
    // key id2 = nil, so the rejection exercises ONLY plain derived serde
    // `deny_unknown_fields` (→ Decode via `entry.rs:47-59`). Map header
    // counts all 3 present entries.
    decode(&[0x83, 0x00, 0xa1, b's', 0x01, 0x01, 0x02, 0xc0]);
    // Wrong member type: action nil.
    decode(&[0x82, 0x00, 0xa1, b's', 0x01, 0xc0]);
    // Unknown nested variant index inside action.
    decode(&[0x82, 0x00, 0xa1, b's', 0x01, 0x05]);
    // Empty enum map inside action.
    decode(&[0x82, 0x00, 0xa1, b's', 0x01, 0x80]);
    // Second enum-map entry inside action.
    decode(&[0x82, 0x00, 0xa1, b's', 0x01, 0x82, 0x00, 0xc0, 0x01, 0xc0]);
    // Trailing bytes after a valid frame.
    let mut trailing = ALTER_SUB_PAUSE.to_vec();
    trailing.push(0xff);
    decode(&trailing);
    // Scalar where a struct map is expected.
    decode(&[0x00]);
    // String enum tag inside action → InvalidIdentifier.
    let error = wire_decode::<AlterSubscriptionOp>(&[0x82, 0x00, 0xa1, b's', 0x01, 0xa1, b'x'])
        .unwrap_err();
    assert!(
        typed_error_contract::matches(&error, Expected::InvalidIdentifier),
        "{error:?}"
    );
    // Signed enum tag inside action → InvalidIdentifier.
    let error = wire_decode::<AlterSubscriptionOp>(&[0x82, 0x00, 0xa1, b's', 0x01, 0xd0, 0x00])
        .unwrap_err();
    assert!(
        typed_error_contract::matches(&error, Expected::InvalidIdentifier),
        "{error:?}"
    );
}

#[test]
fn subscription_source_rejects_plain_serde_decode_classes() {
    let decode = |bytes: &[u8]| {
        let error = wire_decode::<SubscriptionSource>(bytes).unwrap_err();
        assert!(
            typed_error_contract::matches(&error, Expected::Decode),
            "{error:?}"
        );
    };
    // Undeclared member id 5 (declared members are 0, 2, and 4): an otherwise
    // valid source with undeclared id5 = nil exercises unknown-member rejection.
    decode(&[
        0x83, //
        0x00, 0xa5, b'u', b's', b'e', b'r', b's', //
        0x02, 0x00, //
        0x05, 0xc0, // undeclared id5 (declared ids are 0, 2, and 4)
    ]);
    // Forbidden former filter member 1, even with an otherwise valid map.
    decode(&[
        0x83, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0xc0, 0x02, 0x00,
    ]);
    // Forbidden reserved member 3.
    decode(&[0x82, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x03, 0xc0]);
    // A text key is not an alias for numeric member 4.
    let error = wire_decode::<SubscriptionSource>(&[
        0x82, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0xa6, b'f', b'i', b'l', b't', b'e', b'r',
        0xc0,
    ])
    .unwrap_err();
    assert!(
        typed_error_contract::matches(&error, Expected::InvalidIdentifier),
        "{error:?}"
    );
    // Duplicate numeric member 0 is refused.
    decode(&[
        0x83, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x00, 0xa5, b'u', b's', b'e', b'r', b's',
        0x02, 0x00,
    ]);
    // Truncated numeric map is malformed.
    decode(&[0x82, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x02]);
    // Wrong member type for `events`: an explicit nil is NOT a valid
    // EventMask value (the enum field is NOT Option-wrapped, and rmp-serde
    // enum decode of nil fails inside rmp-serde's decoder) → Decode.
    decode(&[0x82, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x02, 0xc0]);
    // Wrong member type for `events`: a bool marker → Decode.
    decode(&[0x82, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x02, 0xc3]);
    // Unknown EventMask enum index: 0x03 is a well-typed integer outside
    // EventMask's declared range 0..=2 → the derived "unknown variant"
    // error → Decode.
    decode(&[0x82, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x02, 0x03]);
    // Trailing bytes after a valid frame.
    let mut trailing = SOURCE_MINIMAL.to_vec();
    trailing.push(0xff);
    decode(&trailing);
    // Scalar where a struct map is expected.
    decode(&[0x00]);
    // Positional array where a struct map expected: the numeric sequence
    // class is Decode(Syntax(_)) — plain rmp-serde rejects the array shape
    // inside the numeric wire decoder; the retired PositionalStruct class
    // no longer applies here.
    let error = wire_decode::<SubscriptionSource>(&[0x90]).unwrap_err();
    assert!(
        matches!(
            error,
            crate::wire::codec::StrictIdsError::Decode(rmp_serde::decode::Error::Syntax(_))
        ),
        "{error:?}"
    );
    // Signed member identifier.
    let error = wire_decode::<SubscriptionSource>(&[0x81, 0xd0, 0x00, 0x00]).unwrap_err();
    assert!(
        typed_error_contract::matches(&error, Expected::InvalidIdentifier),
        "{error:?}"
    );
    // String member identifier.
    let error = wire_decode::<SubscriptionSource>(&[0x81, 0xa1, b'x', 0x00]).unwrap_err();
    assert!(
        typed_error_contract::matches(&error, Expected::InvalidIdentifier),
        "{error:?}"
    );
    // Wrong member type for `table`: a scalar integer is rejected by the
    // TableRef hand-written multi-shape deserializer as InvalidShape
    // (classified exactly as in
    // `converted/batch_side/table_ref_tests.rs::table_ref_wire_rejects_...`).
    let error = wire_decode::<SubscriptionSource>(&[0x82, 0x00, 0x00, 0x02, 0x00]).unwrap_err();
    assert!(
        matches!(error, crate::wire::codec::StrictIdsError::InvalidShape),
        "{error:?}"
    );
}
