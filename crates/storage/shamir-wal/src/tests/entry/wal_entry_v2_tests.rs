use bytes::Bytes;
use shamir_types::types::record_id::RecordId;

use crate::event_header::{WalEventHeader, WalExtraChange};
use crate::segment::frame_reader::MAX_FRAME_BYTES;
use crate::wal_entry_v2::{
    WalEntryV2, WalOpV2, WAL_OLD_FORMAT_REFUSAL, WAL_V2_LAST_BINCODE_VERSION, WAL_V2_MAGIC,
    WAL_V2_MAX_BODY_BYTES, WAL_V2_VERSION, WAL_V2_VERSION_LEGACY, WAL_V2_VERSION_PRE_EVENT,
};
use shamir_types::access::Actor;

fn rid(n: u8) -> RecordId {
    let mut a = [0u8; 16];
    a[15] = n;
    RecordId(a)
}

/// Bounded hex dump for failure messages.
fn hex(bytes: &[u8]) -> String {
    const CAP: usize = 64;
    let n = bytes.len().min(CAP);
    let mut s = String::new();
    for b in &bytes[..n] {
        s.push_str(&format!("{b:02x} "));
    }
    if bytes.len() > CAP {
        s.push_str("...");
    }
    s.trim_end().to_string()
}

/// Byte comparison that prints both dumps and the first differing offset.
fn assert_bytes_eq(actual: &[u8], expected: &[u8], what: &str) {
    if actual == expected {
        return;
    }
    let offset = actual
        .iter()
        .zip(expected.iter())
        .position(|(a, b)| a != b)
        .unwrap_or(actual.len().min(expected.len()));
    panic!(
        "{what}: first difference at offset {offset}, lengths {} (actual) vs {} (expected); \
         actual hex {}; expected hex {}",
        actual.len(),
        expected.len(),
        hex(actual),
        hex(expected)
    );
}

/// Frame an entry the way versions 1-3 did: `[magic][version][body]`.
///
/// The body is never reached — the header check refuses a retired version
/// before a single body byte is parsed — so it is the CURRENT encoder's bytes.
/// That keeps these fixtures independent of the retired body codec while still
/// exercising the real dispatch.
fn legacy_frame(version: u8, entry: &WalEntryV2) -> Vec<u8> {
    let body = entry.encode().expect("current body for a legacy frame");
    let mut bytes = WAL_V2_MAGIC.to_vec();
    bytes.push(version);
    bytes.extend_from_slice(&body[5..]);
    bytes
}

fn sample_entry() -> WalEntryV2 {
    WalEntryV2 {
        txn_id: 42,
        repo_id_interned: 7,
        started_at_ns: 1_234_567_890,
        commit_version: 123,
        ops: vec![
            WalOpV2::Put {
                table_id_interned: 7,
                rid: rid(1),
                body: Bytes::from_static(b"hello"),
            },
            WalOpV2::Delete {
                table_id_interned: 7,
                rid: rid(2),
            },
            WalOpV2::IndexPut {
                table_id_interned: 7,
                idx_id: 11,
                key: Bytes::from_static(b"k"),
                value: Bytes::from_static(b"v"),
            },
            WalOpV2::IndexDel {
                table_id_interned: 7,
                idx_id: 11,
                key: Bytes::from_static(b"k2"),
            },
            WalOpV2::InternerOverlayMerge {
                entries: vec![(100, "email".into()), (101, "score".into())],
            },
            WalOpV2::CounterDelta {
                table_id_interned: 5,
                delta: -3,
            },
        ],
        interner_delta: vec![],
        event: None,
    }
}

fn sample_header() -> WalEventHeader {
    WalEventHeader {
        repo: "repo-name".into(),
        actor: Actor::System,
        tx_id: 5,
        timestamp_ns: 8,
        table_names: vec![(3, "table-name".into())],
        extra_changes: vec![WalExtraChange {
            table_id_interned: 3,
            change_index: 0,
            key: Bytes::from_static(b"not-a-rid"),
            value: Some(Bytes::from_static(b"body")),
        }],
    }
}

// ---------------------------------------------------------------------------
// Envelope: the 5-byte header keeps its shape, the body is postcard
// ---------------------------------------------------------------------------

#[test]
fn encode_writes_the_magic_current_version_and_the_reference_postcard_body() {
    let entry = sample_entry();
    let bytes = entry.encode().unwrap();

    assert_bytes_eq(&bytes[..4], &WAL_V2_MAGIC, "frame magic");
    assert_bytes_eq(
        &bytes[4..5],
        &[WAL_V2_VERSION],
        "frame version byte (postcard body)",
    );
    // The body is exactly what the reference postcard encoder produces for the
    // same value at test time — no hand-typed payload bytes.
    let reference = postcard::to_stdvec(&entry).expect("reference postcard encode");
    assert_bytes_eq(&bytes[5..], &reference, "frame body vs reference encoder");
}

#[test]
fn frame_header_validation_is_cheap_and_version_aware() {
    assert!(WalEntryV2::validate_frame_header(b"").is_err());
    assert!(WalEntryV2::validate_frame_header(b"WAL2").is_err());
    assert!(WalEntryV2::validate_frame_header(b"NOPE\x01").is_err());
    assert!(WalEntryV2::validate_frame_header(b"WAL2\xff").is_err());

    let current = [
        WAL_V2_MAGIC.as_slice(),
        &[WAL_V2_VERSION],
        b"malformed body",
    ]
    .concat();
    assert!(WalEntryV2::validate_frame_header(&current).is_ok());
    assert!(WalEntryV2::decode(&current).is_err());

    // Every bincode-era version is refused by the header check alone, so the
    // append path never writes a frame replay would hard-fail on.
    for version in [
        WAL_V2_VERSION_LEGACY,
        WAL_V2_VERSION_PRE_EVENT,
        WAL_V2_LAST_BINCODE_VERSION,
    ] {
        let bytes = [WAL_V2_MAGIC.as_slice(), &[version], b"legacy body"].concat();
        let header_err = WalEntryV2::validate_frame_header(&bytes).unwrap_err();
        assert!(
            WalEntryV2::is_old_format_refusal(&header_err),
            "version {version} header: expected the old-format refusal, got: {header_err}"
        );
        let decode_err = WalEntryV2::decode(&bytes).unwrap_err();
        assert!(
            WalEntryV2::is_old_format_refusal(&decode_err),
            "version {version} body: expected the old-format refusal, got: {decode_err}"
        );
    }
}

// ---------------------------------------------------------------------------
// Old-format refusals (versions 1-3 wrote a bincode body)
// ---------------------------------------------------------------------------

#[test]
fn old_format_frames_of_every_historical_layout_are_refused_and_name_the_version() {
    let base = sample_entry();
    // The three retired versions exist and are refused by the header alone;
    // version 3 carried today's struct, version 2 the same without `event`,
    // version 1 the pre-HIGH-5 layout without `commit_version` (that
    // historical pair is why version 1 used to need two shadow shapes and an
    // ambiguity check; both are gone).
    let v3_source = WalEntryV2 {
        event: Some(sample_header()),
        ..base.clone()
    };

    for (version, frame) in [
        (
            WAL_V2_VERSION_LEGACY,
            legacy_frame(WAL_V2_VERSION_LEGACY, &base),
        ),
        (
            WAL_V2_VERSION_PRE_EVENT,
            legacy_frame(WAL_V2_VERSION_PRE_EVENT, &base),
        ),
        (
            WAL_V2_LAST_BINCODE_VERSION,
            legacy_frame(WAL_V2_LAST_BINCODE_VERSION, &v3_source),
        ),
    ] {
        let error = WalEntryV2::decode(&frame).unwrap_err();
        assert!(
            WalEntryV2::is_old_format_refusal(&error),
            "version {version}: expected the typed old-format refusal, got: {error}; \
             frame hex {}",
            hex(&frame)
        );
        let text = error.to_string();
        assert!(
            text.contains(WAL_OLD_FORMAT_REFUSAL),
            "version {version}: refusal must carry the stable marker: {text}"
        );
        assert!(
            text.contains(&format!("version {version}")),
            "version {version}: refusal must name the version it found: {text}"
        );
        assert!(
            text.contains("export and import"),
            "version {version}: refusal must name the remedy: {text}"
        );
        assert!(
            matches!(error, shamir_storage::error::DbError::Codec(_)),
            "version {version}: persisted-data refusal must be a Codec error: {error}"
        );
    }
}

#[test]
fn the_old_bytes_of_the_same_entry_are_refused_while_its_postcard_bytes_decode() {
    let entry = sample_entry();
    let current = entry.encode().unwrap();
    assert_eq!(
        WalEntryV2::decode(&current).expect("v4 frame must decode"),
        entry
    );

    // The identical value, encoded by the old writer.
    let old = legacy_frame(WAL_V2_LAST_BINCODE_VERSION, &entry);
    assert_bytes_eq(&old[..4], &current[..4], "old frame keeps the WAL2 magic");
    assert_bytes_eq(
        &old[4..5],
        &[WAL_V2_LAST_BINCODE_VERSION],
        "old frame version byte",
    );
    let error = WalEntryV2::decode(&old).unwrap_err();
    assert!(
        WalEntryV2::is_old_format_refusal(&error),
        "old bytes of a decodable entry must be refused by version, got: {error}"
    );
}

#[test]
fn a_future_version_is_an_unsupported_version_error_not_an_old_format_refusal() {
    let mut bytes = sample_entry().encode().unwrap();
    bytes[4] = WAL_V2_VERSION + 1;
    let error = WalEntryV2::decode(&bytes).unwrap_err();
    assert!(
        error.to_string().contains("unsupported version"),
        "unknown future version must be a decode error, got: {error}"
    );
    assert!(
        !WalEntryV2::is_old_format_refusal(&error),
        "a future version is not an old-format refusal: {error}"
    );
}

/// Version 4 is the same body without table incarnations: an entry left by the
/// previous release must still replay.
#[test]
fn a_version_4_frame_is_still_decoded_and_appendable() {
    let entry = sample_entry();
    let old = legacy_frame(4, &entry);
    assert_eq!(WalEntryV2::decode(&old).expect("v4 frame"), entry);
    assert!(WalEntryV2::validate_frame_header(&old).is_ok());
}

/// A v4 frame frozen as literal bytes — not produced by the current encoder.
///
/// Hand-derived from the historical schema at git snapshot `936b1e8f0`
/// (PR #709, the bincode-to-postcard migration that introduced version 4):
/// `WAL_V2_VERSION: u8 = 4`, body `[WAL2][4][postcard]`; `WalEntryV2` field
/// order, `WalOpV2` variant indices (Put=0, Delete=1, CounterDelta=5),
/// `WalEventHeader`, `Actor` (System = 0), `RecordId` via `serialize_bytes`
/// (0x10 length prefix) and `serde_bytes` strings/byte strings all match
/// today's. Every integer varint is a single byte, so each byte is explicit.
/// Decode assertions are independent values, never `encode()`.
#[test]
fn a_frozen_version_4_frame_decodes_to_its_historical_meaning() {
    let frozen = a_frozen_version_4_frame_bytes();

    // The frame is genuinely version 4, not today's output re-headered.
    assert_eq!(&frozen[..4], &b"WAL2"[..]);
    assert_eq!(frozen[4], 4);
    assert_ne!(frozen[4], WAL_V2_VERSION);
    assert!(WalEntryV2::validate_frame_header(frozen).is_ok());

    let entry = WalEntryV2::decode(frozen).expect("frozen v4 frame must decode");
    // Independent values — field order inside the decoder is pinned by these.
    assert_eq!(entry.txn_id, 0x2A);
    assert_eq!(entry.repo_id_interned, 0x07);
    assert_eq!(entry.started_at_ns, 0x21);
    assert_eq!(entry.commit_version, 0x77);
    assert_eq!(entry.ops.len(), 3);
    assert_eq!(
        entry.ops[0],
        WalOpV2::Put {
            table_id_interned: 0x55,
            rid: rid(0x11),
            body: Bytes::from_static(b"v4-frozen"),
        }
    );
    assert_eq!(
        entry.ops[1],
        WalOpV2::Delete {
            table_id_interned: 0x55,
            rid: rid(0x12),
        }
    );
    assert_eq!(
        entry.ops[2],
        WalOpV2::CounterDelta {
            table_id_interned: 0x66,
            delta: -7,
        }
    );
    assert_eq!(
        entry.interner_delta,
        vec![(0x33, "v4_legacy_field".to_string(), 0x44)]
    );
    let event = entry.event.as_ref().expect("frozen entry stamps an event");
    assert_eq!(event.repo, "v4-provenance-repo");
    assert_eq!(event.actor, Actor::System);
    assert_eq!(event.tx_id, 0x5A);
    assert_eq!(event.timestamp_ns, 0x3C);
    assert_eq!(event.table_names, vec![(0x55, "legacy_table".to_string())]);
    assert_eq!(event.extra_changes.len(), 1);
    let extra = &event.extra_changes[0];
    assert_eq!(extra.table_id_interned, 0x66);
    assert_eq!(extra.change_index, 1);
    assert_eq!(extra.key, Bytes::from_static(b"non-rid-key"));
    assert_eq!(extra.value.as_deref(), Some(&b"extra-value"[..]));
}

/// The frozen v4 frame, once read, must re-enter the WAL as a v5 frame that
/// preserves the meaning. Byte equality between the versions is NOT required.
#[test]
fn a_frozen_version_4_entry_re_written_as_v5_keeps_its_meaning() {
    let entry =
        WalEntryV2::decode(a_frozen_version_4_frame_bytes()).expect("frozen v4 frame must decode");

    let v5 = entry.encode().unwrap();
    assert_bytes_eq(&v5[..4], &WAL_V2_MAGIC, "v5 frame keeps the WAL2 magic");
    assert_eq!(
        v5[4], WAL_V2_VERSION,
        "re-writer stamps the current version"
    );
    let reread = WalEntryV2::decode(&v5).expect("v5 frame must decode");
    assert_eq!(reread, entry, "meaning survives the v4 -> v5 re-write");
}

/// The frozen frame bytes — the ONE copy, shared by the frozen-frame tests.
/// Every integer here is a single-byte varint. Layout:
/// `WAL2` `04` | txn `2a` repo `07` started `21` commit_version `77` | ops
/// `03`: Put(`55`, `10`+rid …`11`, `v4-frozen`), Delete(`55`, `10`+rid …`12`),
/// CounterDelta(`66`, −7 = zigzag `0d`) | interner_delta `01`:
/// (`33`, "v4_legacy_field", `44`) | event `01`: "v4-provenance-repo",
/// System `00`, tx `5a`, ts `3c`, table_names `01`: (`55`, "legacy_table"),
/// extra_changes `01`: (`66`, index `01`, "non-rid-key", Some("extra-value")).
fn a_frozen_version_4_frame_bytes() -> &'static [u8] {
    &[
        b'W', b'A', b'L', b'2', // magic
        0x04, // version 4, written by the version-4 build
        0x2a, 0x07, 0x21, 0x77, // txn_id, repo, started_at_ns, commit_version
        0x03, // 3 ops
        0x00, 0x55, // Put, table 0x55
        0x10, // rid length prefix (RecordId serializes via serialize_bytes)
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x11, // rid
        0x09, b'v', b'4', b'-', b'f', b'r', b'o', b'z', b'e', b'n', // body
        0x01, 0x55, // Delete, table 0x55
        0x10, // rid length prefix
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x12, // rid
        0x05, 0x66, 0x0d, // CounterDelta, table 0x66, delta -7 (zigzag 13)
        0x01, 0x33, // interner_delta: 1 entry, token 0x33
        0x0f, b'v', b'4', b'_', b'l', b'e', b'g', b'a', b'c', b'y', b'_', b'f', b'i', b'e', b'l',
        b'd', // "v4_legacy_field"
        0x44, // intern id 0x44
        0x01, // event: Some
        0x12, b'v', b'4', b'-', b'p', b'r', b'o', b'v', b'e', b'n', b'a', b'n', b'c', b'e', b'-',
        b'r', b'e', b'p', b'o', // "v4-provenance-repo"
        0x00, // actor: System
        0x5a, 0x3c, // tx_id, timestamp_ns
        0x01, 0x55, 0x0c, b'l', b'e', b'g', b'a', b'c', b'y', b'_', b't', b'a', b'b', b'l',
        b'e', // table_names: (0x55, "legacy_table")
        0x01, 0x66, 0x01, // extra_changes: 1, table 0x66, change_index 1
        0x0b, b'n', b'o', b'n', b'-', b'r', b'i', b'd', b'-', b'k', b'e', b'y', 0x01, 0x0b, b'e',
        b'x', b't', b'r', b'a', b'-', b'v', b'a', b'l', b'u',
        b'e', // key "non-rid-key", value: Some("extra-value")
    ]
}

#[test]
fn a_table_incarnation_round_trips_and_is_sized_exactly() {
    let marker = WalOpV2::TableIncarnation {
        table_id_interned: 7,
        incarnation: rid(3),
    };
    assert_eq!(marker.table_token(), Some(7));
    let entry = WalEntryV2::new(1, 2, vec![marker.clone()]);
    let encoded = entry.encode().unwrap();
    assert_eq!(WalEntryV2::decode(&encoded).unwrap(), entry);
    let empty = WalEntryV2::new(1, 2, vec![]).encoded_len().unwrap();
    assert_eq!(encoded.len() - empty, marker.encoded_len());
}

// ---------------------------------------------------------------------------
// Round trips and canonical encoding
// ---------------------------------------------------------------------------

#[test]
fn round_trip_all_op_variants() {
    let entry = sample_entry();
    let encoded = entry.encode().unwrap();
    let decoded = WalEntryV2::decode(&encoded).unwrap();
    assert_eq!(entry, decoded);
}

#[test]
fn round_trip_preserves_the_event_header_and_interner_delta() {
    let entry = WalEntryV2 {
        interner_delta: vec![(3, "email".into(), 100), (3, "score".into(), 101)],
        event: Some(sample_header()),
        ..sample_entry()
    };
    let encoded = entry.encode().unwrap();
    assert_bytes_eq(
        &encoded[4..5],
        &[WAL_V2_VERSION],
        "encoder writes the current version",
    );
    let decoded = WalEntryV2::decode(&encoded).unwrap();
    assert_eq!(entry, decoded);
    assert_eq!(decoded.interner_delta.len(), 2);
    assert!(decoded.event.is_some());
}

#[test]
fn round_trip_with_empty_interner_delta() {
    let entry = sample_entry(); // interner_delta defaults to vec![]
    assert!(entry.interner_delta.is_empty());
    let encoded = entry.encode().unwrap();
    let decoded = WalEntryV2::decode(&encoded).unwrap();
    assert_eq!(entry, decoded);
    assert!(decoded.interner_delta.is_empty());
}

#[test]
fn encoder_is_canonical() {
    let entry = WalEntryV2 {
        interner_delta: vec![(3, "email".into(), 100)],
        event: Some(sample_header()),
        ..sample_entry()
    };
    let encoded = entry.encode().unwrap();
    let decoded = WalEntryV2::decode(&encoded).expect("decode");
    let reencoded = decoded.encode().expect("re-encode");
    assert_bytes_eq(&reencoded, &encoded, "encoder must stay canonical");
}

// ---------------------------------------------------------------------------
// Decode refusals
// ---------------------------------------------------------------------------

#[test]
fn decode_rejects_short_input() {
    assert!(WalEntryV2::decode(b"").is_err());
    assert!(WalEntryV2::decode(b"WAL").is_err());
    assert!(WalEntryV2::decode(b"WAL2").is_err());
}

#[test]
fn decode_rejects_bad_magic() {
    let mut bytes = sample_entry().encode().unwrap();
    bytes[0] = b'X';
    assert_bytes_eq(&bytes[..4], b"XAL2", "mutated magic under test");
    assert!(WalEntryV2::decode(&bytes).is_err());
}

#[test]
fn decode_rejects_unknown_version() {
    let mut bytes = sample_entry().encode().unwrap();
    bytes[4] = 99;
    assert!(WalEntryV2::decode(&bytes).is_err());
}

#[test]
fn decode_rejects_a_truncated_body() {
    let encoded = sample_entry().encode().unwrap();
    for cut in 5..encoded.len() {
        assert!(
            WalEntryV2::decode(&encoded[..cut]).is_err(),
            "a frame truncated to {cut} of {} bytes must not decode",
            encoded.len()
        );
    }
}

#[test]
fn decode_rejects_trailing_bytes_after_the_body() {
    let encoded = sample_entry().encode().unwrap();
    let mut trailing = encoded.clone();
    trailing.push(0x00);
    assert_bytes_eq(
        &trailing[..encoded.len()],
        &encoded,
        "trailing-byte case keeps a canonical prefix",
    );
    let error = WalEntryV2::decode(&trailing).unwrap_err();
    assert!(
        matches!(error, shamir_storage::error::DbError::Codec(_)),
        "expected DbError::Codec, got: {error}"
    );
}

#[test]
fn wal_body_cap_matches_the_frame_reader_cap() {
    // The frame reader never hands `decode` a body above its payload cap, so
    // the two limits must not drift apart.
    assert_eq!(WAL_V2_MAX_BODY_BYTES, MAX_FRAME_BYTES);
}

// Red before the fix (RV-WAL-645DBB85): short input, bad magic, unsupported
// versions and malformed bodies were classified as DbError::Internal — a
// programmer-error variant — instead of a persisted-data decode failure.
#[test]
fn rv_wal_645dbb85_corrupt_decode_not_internal() {
    let mut unsupported = WAL_V2_MAGIC.to_vec();
    unsupported.push(9);
    let mut malformed_body = WAL_V2_MAGIC.to_vec();
    malformed_body.push(WAL_V2_VERSION);
    malformed_body.extend_from_slice(&[0xFF, 0xFF, 0xFF]);
    let cases: Vec<Vec<u8>> = vec![Vec::new(), b"NOPE!".to_vec(), unsupported, malformed_body];
    for bytes in &cases {
        let err = WalEntryV2::decode(bytes).unwrap_err();
        assert!(
            !matches!(err, shamir_storage::error::DbError::Internal(_)),
            "corruption misclassified as Internal: {err}"
        );
        assert!(
            matches!(err, shamir_storage::error::DbError::Codec(_)),
            "expected Codec classification, got: {err}"
        );
        assert!(
            !WalEntryV2::is_old_format_refusal(&err),
            "corruption must not masquerade as an old-format refusal: {err}"
        );
    }
}

// ---------------------------------------------------------------------------
// Size accounting stays exact against the encoder
// ---------------------------------------------------------------------------

#[test]
fn encoded_lengths_match_the_entry_encoder_for_every_op_variant_and_boundary() {
    let op_cases = vec![
        WalOpV2::Put {
            table_id_interned: 0,
            rid: rid(1),
            body: Bytes::new(),
        },
        WalOpV2::Delete {
            table_id_interned: 4,
            rid: rid(2),
        },
        WalOpV2::IndexPut {
            table_id_interned: 3,
            idx_id: 7,
            key: Bytes::from_static(b"key"),
            value: Bytes::from_static(b"value"),
        },
        WalOpV2::IndexDel {
            table_id_interned: 3,
            idx_id: 7,
            key: Bytes::from_static(b"key"),
        },
        WalOpV2::InternerOverlayMerge {
            entries: vec![
                (1, String::new()),
                (2, "x".into()),
                (3, "n".repeat(127)),
                (4, "n".repeat(128)),
                (5, "n".repeat(65_535)),
            ],
        },
        WalOpV2::CounterDelta {
            table_id_interned: 9,
            delta: -1,
        },
    ];
    let empty = WalEntryV2::new(1, 2, vec![]).encoded_len().unwrap();
    for op in op_cases {
        let entry = WalEntryV2::new(1, 2, vec![op.clone()]);
        // Subtracting the empty entry removes the fixed body and the ops count;
        // this catches any encoded_len model drifting from the actual encoder.
        assert_eq!(
            entry.encoded_len().unwrap() - empty,
            op.encoded_len(),
            "per-op length drifted from the encoder for {op:?}"
        );
        let encoded = entry.encode().unwrap();
        assert_eq!(
            entry.encoded_len().unwrap(),
            encoded.len(),
            "entry length must equal the encoder output"
        );
    }
    for body_len in [0, 1, 127, 128, 65_535, 65_536] {
        let entry = WalEntryV2::new(
            1,
            2,
            vec![WalOpV2::Put {
                table_id_interned: 0,
                rid: rid(9),
                body: Bytes::from(vec![b'x'; body_len]),
            }],
        );
        // Length-prefix transition boundaries expose hand-derived byte formulas.
        assert_eq!(entry.encoded_len().unwrap(), entry.encode().unwrap().len());
    }
}

#[test]
fn encoded_entry_length_matches_encoder_with_event_delta_and_overlay() {
    let base = WalEntryV2::new(
        1,
        2,
        vec![WalOpV2::Put {
            table_id_interned: 3,
            rid: rid(1),
            body: Bytes::from_static(b"body"),
        }],
    );
    for (with_event, with_delta, with_overlay) in [
        (false, false, false),
        (false, true, false),
        (true, false, false),
        (true, true, false),
        (false, true, true),
        (true, true, true),
    ] {
        let mut entry = base.clone();
        if with_overlay {
            entry.ops.push(WalOpV2::InternerOverlayMerge {
                entries: vec![(4, "overlay".into())],
            });
        }
        if with_delta {
            entry.interner_delta = vec![
                (3, String::new(), 4),
                (3, "x".into(), 8),
                (3, "n".repeat(127), 5),
                (3, "n".repeat(128), 6),
                (3, "n".repeat(65_535), 7),
            ];
        }
        if with_event {
            entry.event = Some(sample_header());
        }
        // Event, delta, and overlay combinations track the encoder exactly.
        assert_eq!(entry.encoded_len().unwrap(), entry.encode().unwrap().len());
    }
}

/// Catches encoder drift by testing the public entry measurement directly.
#[test]
fn empty_entry_encoded_length_matches_encoder() {
    let entry = WalEntryV2::new(1, 2, vec![]);
    assert_eq!(entry.encoded_len().unwrap(), entry.encode().unwrap().len());
}

/// Catches the old hand-derived size-bound comments, not a behavior contract.
#[test]
fn size_bound_on_large_batch() {
    // 100 small Put ops, each 50 bytes body — roughly 5KB raw.
    // Postcard adds a per-field overhead of a varint tag and varint lengths.
    // Acceptance: encoded fits in 10KB.
    let ops: Vec<_> = (0..100u8)
        .map(|i| WalOpV2::Put {
            table_id_interned: 0,
            rid: rid(i),
            body: Bytes::from(vec![b'x'; 50]),
        })
        .collect();
    let entry = WalEntryV2::new(1, 0, ops);
    let encoded = entry.encode().unwrap();
    assert!(
        encoded.len() < 10240,
        "encoded size {} should be < 10KB",
        encoded.len()
    );
}
