use serde::{Deserialize, Serialize};

use crate::admin::{PurgeHistoryOp, PurgeScope};
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};

// PurgeScope is a snake_case-renamed extern-tagged enum; the rename does not
// affect the declaration-order ids: 0 OlderThan, 1 OlderThanAge.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum PurgeScopeTwin {
    OlderThan { timestamp: u64 },
    OlderThanAge { age_secs: u64 },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PurgeHistoryOpTwin {
    pub purge_history: String,
    #[serde(default = "default_repo")]
    pub repo: String,
    pub scope: PurgeScopeTwin,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hmac: Option<String>,
}

fn default_repo() -> String {
    "main".to_string()
}

// 5 bytes; recount 1: 1 outer map + 1 id + 1 payload map + 1 id + 1 fixint;
// recount 2: counted token by token from the literal below.
const SCOPE_AGE_60: &[u8] = &[0x81, 0x01, 0x81, 0x00, 0x3c];
// 13 bytes; recount 1: 2 outer + 1 payload header + 1 id + 9 uint64;
// recount 2: token count.
const SCOPE_OLDER_U64_MAX: &[u8] = &[
    0x81, 0x00, 0x81, 0x00, 0xcf, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
];

#[test]
fn purge_scope_variants_have_exact_bytes_and_named_twins() {
    let cases = [
        (
            PurgeScope::OlderThan { timestamp: 0 },
            PurgeScopeTwin::OlderThan { timestamp: 0 },
            &[0x81, 0x00, 0x81, 0x00, 0x00][..], // 5 bytes; recount: 2+1+1+1; recount2: token count.
        ),
        (
            PurgeScope::OlderThanAge { age_secs: 60 },
            PurgeScopeTwin::OlderThanAge { age_secs: 60 },
            SCOPE_AGE_60,
        ),
        (
            PurgeScope::OlderThan {
                timestamp: u64::MAX,
            },
            PurgeScopeTwin::OlderThan {
                timestamp: u64::MAX,
            },
            SCOPE_OLDER_U64_MAX,
        ),
        (
            PurgeScope::OlderThanAge { age_secs: u64::MAX },
            PurgeScopeTwin::OlderThanAge { age_secs: u64::MAX },
            &[
                0x81, 0x01, 0x81, 0x00, 0xcf, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
            ][..], // 13; recount: 2+1+2+9; recount2: token count.
        ),
    ];
    for (value, twin, golden) in cases {
        assert_eq!(wire_encode(&value).unwrap(), golden);
        assert_eq!(wire_decode::<PurgeScope>(golden).unwrap(), value);
        let named = rmp_serde::to_vec_named(&value).unwrap();
        assert_eq!(named, rmp_serde::to_vec_named(&twin).unwrap());
        assert_eq!(
            rmp_serde::from_slice::<PurgeScopeTwin>(&named).unwrap(),
            twin
        );
    }
}

#[test]
fn purge_scope_u64_boundaries_exact_widths_and_round_trips_both_variants() {
    // (value, exact uint suffix): fixint 1 byte, uint8 2, uint16 3,
    // uint32 5, uint64 9; frame = outer 2 + payload 2 + suffix.
    let boundaries: [(u64, usize, &[u8]); 10] = [
        (0, 1, &[0x00][..]),
        (127, 1, &[0x7f][..]),
        (128, 2, &[0xcc, 0x80][..]),
        (255, 2, &[0xcc, 0xff][..]),
        (256, 3, &[0xcd, 0x01, 0x00][..]),
        (65_535, 3, &[0xcd, 0xff, 0xff][..]),
        (65_536, 5, &[0xce, 0x00, 0x01, 0x00, 0x00][..]),
        (4_294_967_295, 5, &[0xce, 0xff, 0xff, 0xff, 0xff][..]),
        (
            4_294_967_296,
            9,
            &[0xcf, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00][..],
        ),
        (
            u64::MAX,
            9,
            &[0xcf, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff][..],
        ),
    ];
    for (v, suffix_len, suffix) in boundaries {
        let frame_len = 4 + suffix_len;
        for (variant, id, expected_scope) in [
            (
                PurgeScope::OlderThan { timestamp: v },
                0x00u8,
                PurgeScopeTwin::OlderThan { timestamp: v },
            ),
            (
                PurgeScope::OlderThanAge { age_secs: v },
                0x01u8,
                PurgeScopeTwin::OlderThanAge { age_secs: v },
            ),
        ] {
            let mut expected = vec![0x81, id, 0x81, 0x00];
            expected.extend_from_slice(suffix);
            assert_eq!(wire_encode(&variant).unwrap(), &expected[..]);
            assert_eq!(expected.len(), frame_len);
            assert_eq!(wire_decode::<PurgeScope>(&expected).unwrap(), variant);
            let named = rmp_serde::to_vec_named(&variant).unwrap();
            assert_eq!(named, rmp_serde::to_vec_named(&expected_scope).unwrap());
            // Nested inside PurgeHistoryOp: hand frame {0: "users", 1: "main",
            // 2: scope, 3: "ab"} with the exact scope bytes decodes to the
            // same value for every boundary of both variants.
            let mut frame = vec![0x84, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0xa4];
            frame.extend_from_slice(b"main");
            frame.extend_from_slice(&[0x02]);
            frame.extend_from_slice(&expected);
            frame.extend_from_slice(&[0x03, 0xa2, b'a', b'b']);
            // The nested integer boundary encoding is exact-pinned for BOTH
            // types: wire_encode of the matching PurgeHistoryOp must equal
            // the hand frame byte for byte (all four members present), and
            // the frame decodes to that same value.
            let purge_value = PurgeHistoryOp {
                purge_history: "users".into(),
                repo: "main".into(),
                scope: variant.clone(),
                hmac: Some("ab".into()),
            };
            assert_eq!(wire_encode(&purge_value).unwrap(), &frame[..]);
            assert_eq!(wire_decode::<PurgeHistoryOp>(&frame).unwrap(), purge_value);
            let decoded = wire_decode::<PurgeHistoryOp>(&frame).unwrap();
            assert_eq!(decoded.scope, variant);
            assert_eq!(decoded.repo, "main");
        }
    }
}

// Field ids: 0 purge_history, 1 repo, 2 scope, 3 hmac (skip when None).
// 24 bytes; recount 1: 1 header + 7 (purge key + a5 users) + 6 (repo key + a4 main)
// + 6 (scope key + 5-byte scope) + 4 (hmac key + a2 ab); recount 2: 24 tokens.
const PURGE_FULL: &[u8] = &[
    0x84, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0xa4, b'm', b'a', b'i', b'n', 0x02, 0x81,
    0x01, 0x81, 0x00, 0x3c, 0x03, 0xa2, b'a', b'b',
];

#[test]
fn purge_history_full_frame_has_exact_bytes_and_named_twin() {
    let value = PurgeHistoryOp {
        purge_history: "users".into(),
        repo: "main".into(),
        scope: PurgeScope::OlderThanAge { age_secs: 60 },
        hmac: Some("ab".into()),
    };
    let twin = PurgeHistoryOpTwin {
        purge_history: "users".into(),
        repo: "main".into(),
        scope: PurgeScopeTwin::OlderThanAge { age_secs: 60 },
        hmac: Some("ab".into()),
    };
    assert_eq!(wire_encode(&value).unwrap(), PURGE_FULL);
    assert_eq!(wire_decode::<PurgeHistoryOp>(PURGE_FULL).unwrap(), value);
    let named = rmp_serde::to_vec_named(&value).unwrap();
    assert_eq!(named, rmp_serde::to_vec_named(&twin).unwrap());
    assert_eq!(
        rmp_serde::from_slice::<PurgeHistoryOpTwin>(&named).unwrap(),
        twin
    );
    // hmac None: serde_derive 1.0.229 counts only emitted fields
    // (ser.rs:348-360 conditional length), so the encoder writes a CORRECT
    // three-entry header; the frame decodes with hmac = None and re-encodes
    // to the identical canonical bytes.
    // 20 bytes; recount 1: 1 header + 7 (purge entry) + 6 (repo entry) + 6 (scope entry);
    // recount 2: token count.
    let absent = PurgeHistoryOp {
        hmac: None,
        ..value.clone()
    };
    let absent_bytes = [
        0x83, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0xa4, b'm', b'a', b'i', b'n', 0x02,
        0x81, 0x01, 0x81, 0x00, 0x3c,
    ];
    assert_eq!(wire_encode(&absent).unwrap(), &absent_bytes[..]);
    let absent_decoded = wire_decode::<PurgeHistoryOp>(&absent_bytes).unwrap();
    assert_eq!(absent_decoded, absent);
    assert_eq!(absent_decoded.hmac, None);
    assert_eq!(wire_encode(&absent_decoded).unwrap(), &absent_bytes[..]);
    // A hand-written frame with repo absent (default "main") decodes fine.
    // 18 bytes; recount 1: 1 header + 7 (purge entry) + 6 (scope entry) + 4 (hmac entry);
    // recount 2: token count.
    let repo_absent = [
        0x83, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x02, 0x81, 0x01, 0x81, 0x00, 0x3c, 0x03,
        0xa2, b'a', b'b',
    ];
    let decoded = wire_decode::<PurgeHistoryOp>(&repo_absent).unwrap();
    assert_eq!(decoded.repo, "main");
    assert_eq!(decoded.purge_history, "users");
    assert_eq!(decoded.hmac.as_deref(), Some("ab"));
    // A CORRECTLY-SIZED three-member map {0, 1, 2} (no hmac entry) decodes
    // with hmac defaulting to None; repo stays the explicit value.
    // 20 bytes; recount 1: 1 header + 7 (purge entry) + 6 (repo entry) + 6 (scope entry);
    // recount 2: token count.
    let hmac_absent = [
        0x83, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0xa4, b'm', b'a', b'i', b'n', 0x02,
        0x81, 0x01, 0x81, 0x00, 0x3c,
    ];
    let decoded = wire_decode::<PurgeHistoryOp>(&hmac_absent).unwrap();
    assert_eq!(decoded.hmac, None);
    assert_eq!(decoded.repo, "main");
    assert_eq!(decoded.scope, PurgeScope::OlderThanAge { age_secs: 60 });
}

fn assert_rejected(bytes: &[u8], expected: Expected) {
    let error = wire_decode::<PurgeScope>(bytes).expect_err("invalid frame decoded");
    assert!(
        typed_error_contract::matches(&error, expected),
        "{bytes:02x?}: {error:?}, expected {expected:?}"
    );
}

#[test]
fn purge_scope_reject_frames_derive_their_classes_from_the_real_paths() {
    assert_rejected(&[0x81, 0xa1, b'x', 0xc0], Expected::InvalidIdentifier);
    assert_rejected(&[0x81, 0xd0, 0x00, 0xc0], Expected::InvalidIdentifier);
    // Unknown unsigned variant index 2 -> Decode (plain serde).
    assert_rejected(&[0x81, 0x02, 0xc0], Expected::Decode);
    // Empty map, bare payload id, second enum-map entry -> Decode.
    assert_rejected(&[0x80], Expected::Decode);
    assert_rejected(&[0x01], Expected::Decode);
    assert_rejected(&[0x82, 0x00, 0xc0, 0x01, 0xc0], Expected::Decode);
    // Wrong payload member type (string where u64) -> Decode.
    assert_rejected(&[0x81, 0x00, 0x81, 0x00, 0xa1, b'x'], Expected::Decode);
    // Positional payload array -> PositionalStruct.
    let error = wire_decode::<PurgeScope>(&[0x81, 0x00, 0x91, 0x00])
        .expect_err("positional payload decoded");
    assert!(matches!(error, StrictIdsError::PositionalStruct));
    // Trailing bytes after the valid canonical golden -> Decode.
    assert_rejected(&[SCOPE_AGE_60, &[0xff][..]].concat(), Expected::Decode);
    // Undeclared member id 1 inside the OlderThan payload map {variant 0:
    // payload {field 0: 60, unknown field 1: 0}} (the enum's
    // deny_unknown_fields applies to the payload struct; declared id is 0)
    // -> Decode.
    assert_rejected(
        &[0x81, 0x00, 0x82, 0x00, 0x3c, 0x01, 0x00],
        Expected::Decode,
    );
}

#[test]
fn purge_history_reject_frames_derive_their_classes_from_the_real_paths() {
    fn reject(bytes: &[u8], expected: Expected) {
        let error = wire_decode::<PurgeHistoryOp>(bytes).expect_err("invalid frame decoded");
        assert!(
            typed_error_contract::matches(&error, expected),
            "{bytes:02x?}: {error:?}, expected {expected:?}"
        );
    }
    // Undeclared member id 4 (declared ids 0..=3) -> Decode (deny_unknown_fields).
    reject(
        &[
            0x85, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0xa4, b'm', b'a', b'i', b'n',
            0x02, 0x81, 0x01, 0x81, 0x00, 0x3c, 0x03, 0xa2, b'a', b'b', 0x04, 0x00,
        ],
        Expected::Decode,
    );
    // Wrong member type: integer where the scope struct map is expected -> Decode.
    reject(
        &[
            0x84, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0xa4, b'm', b'a', b'i', b'n',
            0x02, 0x03, 0x03, 0xa2, b'a', b'b',
        ],
        Expected::Decode,
    );
    // Trailing bytes after the full frame -> Decode.
    reject(&[PURGE_FULL, &[0xff][..]].concat(), Expected::Decode);
    // Scalar where a struct map is expected -> Decode.
    reject(&[0x01], Expected::Decode);
    // Positional array -> PositionalStruct.
    let error = wire_decode::<PurgeHistoryOp>(&[0x94, 0xa1, b'u', 0xa1, b'm', 0x00, 0xc0])
        .expect_err("positional decoded");
    assert!(matches!(error, StrictIdsError::PositionalStruct));
}

// Derive anchors: PurgeScope/PurgeHistoryOp declarations are
// admin/types/db/retention.rs:59-85 (snake_case rename, deny_unknown_fields,
// repo default fn, hmac default+skip); enum ids via
// wire/codec/indexed_keys.rs:289-306 (serialize_newtype/struct_variant
// one-entry map), struct ids via indexed_keys.rs:74-97.
