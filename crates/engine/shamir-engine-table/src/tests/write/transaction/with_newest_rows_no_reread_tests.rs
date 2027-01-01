//! #2721 — unit tests for the shared `newest_row_via` loop. A row whose
//! version is not newer than the transaction snapshot must not trigger any
//! storage read, and a version that keeps moving while it is loaded must be
//! retried until it settles.

use bytes::Bytes;
use std::cell::Cell;

use crate::write::newest_row_via;

#[tokio::test]
async fn no_load_when_version_is_not_newer_than_the_snapshot() {
    for version in [0_u64, 1, 2] {
        let loads = Cell::new(0_usize);
        let (found_version, bytes) = newest_row_via(
            2,
            || version,
            |_version| {
                loads.set(loads.get() + 1);
                std::future::ready(Ok((0, None)))
            },
        )
        .await
        .expect("the snapshot path cannot fail");

        assert_eq!(found_version, version);
        assert!(bytes.is_none(), "the caller keeps the bytes it already had");
        assert_eq!(loads.get(), 0, "no storage read below the snapshot");
    }
}

#[tokio::test]
async fn retries_while_the_version_moves_under_the_load() {
    // The first `version_of` read and the version the loader receives see 3;
    // the loader commits version 4 while the bytes are fetched, so the loop
    // must retry and settle on 4.
    let version = Cell::new(3_u64);
    let loads = Cell::new(0_u64);
    let (found_version, bytes) = newest_row_via(
        2,
        || version.get(),
        |requested| {
            assert_eq!(requested, version.get(), "the newest version is loaded");
            version.set(4);
            loads.set(loads.get() + 1);
            std::future::ready(Ok((version.get(), Some(Bytes::from_static(b"row")))))
        },
    )
    .await
    .expect("a settling version cannot fail");

    assert_eq!(found_version, 4);
    assert_eq!(bytes.as_deref(), Some(b"row".as_slice()));
    assert_eq!(loads.get(), 2, "one retry after the version moved");
}

/// A direct write raises the version of its row before its bytes are there:
/// the version told is the one of the bytes.
#[tokio::test]
async fn the_version_of_the_bytes_is_told() {
    let (found_version, bytes) = newest_row_via(
        2,
        || 4,
        |_attempted| std::future::ready(Ok((3, Some(Bytes::from_static(b"row"))))),
    )
    .await
    .expect("a steady version cannot fail");

    assert_eq!(found_version, 3);
    assert_eq!(bytes.as_deref(), Some(b"row".as_slice()));
}
