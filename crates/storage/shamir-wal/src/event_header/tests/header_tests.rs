//! Format-version tests for the journal-event header (S5c-X I1).

use crate::event_header::{WalEventHeader, WalExtraChange};
use crate::wal_entry_v2::{WalEntryV2, WalOpV2, WAL_V2_MAGIC, WAL_V2_VERSION};

fn rid(n: u8) -> shamir_types::types::record_id::RecordId {
    let mut a = [0u8; 16];
    a[15] = n;
    shamir_types::types::record_id::RecordId(a)
}

fn sample_header() -> WalEventHeader {
    WalEventHeader {
        repo: "main".to_string(),
        actor: shamir_types::access::Actor::User(42),
        tx_id: 7,
        timestamp_ns: 1_000,
        table_names: vec![(9, "users".to_string())],
        extra_changes: vec![WalExtraChange {
            table_id_interned: 9,
            change_index: 1,
            key: bytes::Bytes::from_static(b"sys:key"),
            value: Some(bytes::Bytes::from_static(b"v")),
        }],
    }
}

fn current_entry() -> WalEntryV2 {
    WalEntryV2::new(
        11,
        7,
        vec![
            WalOpV2::Put {
                table_id_interned: 9,
                rid: rid(1),
                body: bytes::Bytes::from_static(b"body"),
            },
            WalOpV2::CounterDelta {
                table_id_interned: 9,
                delta: 1,
            },
        ],
    )
    .with_commit_version(5)
    .with_event_header(sample_header())
}

fn headerless_entry(txn_id: u64) -> WalEntryV2 {
    WalEntryV2::new(
        txn_id,
        7,
        vec![WalOpV2::Delete {
            table_id_interned: 9,
            rid: rid(2),
        }],
    )
    .with_commit_version(txn_id)
}

#[test]
fn current_version_round_trip_preserves_header_and_ops() {
    let entry = current_entry();
    let bytes = entry.encode().unwrap();
    assert_eq!(
        bytes[4], WAL_V2_VERSION,
        "encode writes the current version"
    );
    let decoded = WalEntryV2::decode(&bytes).unwrap();
    assert_eq!(decoded, entry);
    assert!(decoded.event.is_some());
}

/// The header alone carries the event: an entry written without one decodes
/// with `event: None` and yields no journal event, so recovery treats such a
/// commit conservatively instead of inventing a projection.
#[test]
fn entry_without_a_header_round_trips_with_event_none() {
    let entry = headerless_entry(3);
    assert!(entry.event.is_none());
    let decoded = WalEntryV2::decode(&entry.encode().unwrap()).unwrap();
    assert_eq!(decoded, entry);
    assert!(
        decoded.event.is_none(),
        "a headerless entry must not fabricate an event header"
    );
}

#[test]
fn unknown_future_version_fails_closed() {
    let mut bytes = current_entry().encode().unwrap();
    bytes[4] = WAL_V2_VERSION + 1; // a hypothetical future format
    let err = WalEntryV2::decode(&bytes).unwrap_err();
    assert!(
        err.to_string().contains("unsupported version"),
        "unknown version must be a decode error, got: {err}"
    );
}

#[test]
fn torn_and_truncated_frames_never_decode() {
    let bytes = current_entry().encode().unwrap();
    for cut in 0..bytes.len() {
        let res = WalEntryV2::decode(&bytes[..cut]);
        assert!(
            res.is_err(),
            "a frame truncated to {cut} bytes must not decode"
        );
    }
    // Corrupt magic: also a decode error, never a silent skip.
    let mut corrupt = bytes.clone();
    corrupt[0] = b'X';
    assert!(WalEntryV2::decode(&corrupt).is_err());
}

#[tokio::test]
async fn segment_mixing_headerless_and_header_entries_replays_both() {
    let dir = tempfile::TempDir::new().unwrap();
    let set = crate::segment_set::SegmentSet::open(dir.path().to_path_buf(), 1 << 20)
        .await
        .unwrap();

    let with_header = current_entry().encode().unwrap();
    let without_header = headerless_entry(2).encode().unwrap();
    assert_eq!(
        with_header[4], WAL_V2_VERSION,
        "both frames carry the current version"
    );
    assert_eq!(without_header[4], WAL_V2_VERSION);
    assert_eq!(&without_header[..4], &WAL_V2_MAGIC);

    set.append_batch(vec![without_header], 20).await.unwrap();
    set.append_batch(vec![with_header], 30).await.unwrap();

    let replayed = set.replay().await.unwrap();
    assert_eq!(replayed.len(), 2, "both frames must replay");
    assert!(
        replayed[0].event.is_none(),
        "the headerless entry has no event header"
    );
    assert!(
        replayed[1].event.is_some(),
        "the header-bearing entry keeps it"
    );
    assert_eq!(replayed[1].commit_version, 5);
}
