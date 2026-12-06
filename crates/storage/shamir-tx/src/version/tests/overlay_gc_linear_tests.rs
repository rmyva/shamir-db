//! Complexity guard for `VersionedOverlay::gc_upto` (task #2141).
//!
//! The CI harness measured the overlay GC at 19.2 s / 155.1 s / 1,727.9 s for
//! 20k / 40k / 80k entries (about cubic): a per-entry reseek after the cursor
//! key was erased is a failed predecessor search in `scc`. These guards run
//! the cases that were super-linear with a 20 s monotonic limit; the old code
//! needs hours at 100k, the single-pass capture needs well under a second.

use std::time::{Duration, Instant};

use bytes::Bytes;
use shamir_storage::types::RecordKey;

use crate::version::versioned_overlay::VersionedOverlay;

const ENTRIES: u64 = 100_000;
const LIMIT: Duration = Duration::from_secs(20);
const ENTRY_BYTES: usize = 16 + 1 + 64;

fn seq_key(i: u64) -> RecordKey {
    let mut raw = [0u8; 16];
    raw[8..].copy_from_slice(&i.to_be_bytes());
    RecordKey::from_slice(&raw)
}

fn scrambled_key(state: &mut u64) -> RecordKey {
    let mut raw = [0u8; 16];
    for chunk in raw.chunks_mut(8) {
        *state ^= *state << 13;
        *state ^= *state >> 7;
        *state ^= *state << 17;
        chunk.copy_from_slice(&state.to_be_bytes());
    }
    RecordKey::from_slice(&raw)
}

fn fill_sequential(per_version: u64) -> VersionedOverlay {
    let overlay = VersionedOverlay::new();
    for i in 0..ENTRIES {
        overlay.insert(seq_key(i), i / per_version + 1, Bytes::from_static(b"v"));
    }
    overlay
}

#[test]
fn gc_full_cut_of_100k_scrambled_keys_one_version_each_is_fast_and_exact() {
    let overlay = VersionedOverlay::new();
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut keys = Vec::with_capacity(ENTRIES as usize);
    for i in 0..ENTRIES {
        let key = scrambled_key(&mut state);
        overlay.insert(key.clone(), i + 1, Bytes::from_static(b"v"));
        keys.push(key);
    }
    assert_eq!(overlay.len(), ENTRIES as usize);

    let started = Instant::now();
    overlay.gc_upto(ENTRIES, u64::MAX);
    let elapsed = started.elapsed();

    assert!(
        elapsed < LIMIT,
        "gc_upto of {ENTRIES} entries took {elapsed:?}, limit {LIMIT:?}"
    );
    assert_eq!(overlay.len(), 0);
    assert_eq!(overlay.approx_bytes(), 0);
    assert_eq!(overlay.get(keys[0].as_slice(), 1), None);
    overlay.insert(keys[0].clone(), 1, Bytes::from_static(b"again"));
    assert_eq!(overlay.len(), 1);
    assert_eq!(
        overlay.get(keys[0].as_slice(), 1),
        Some(Bytes::from_static(b"again"))
    );
    overlay.gc_upto(ENTRIES, u64::MAX);
    overlay.gc_upto(ENTRIES, u64::MAX);
    assert_eq!(overlay.len(), 0);
}

#[test]
fn gc_small_prefix_of_a_100k_overlay_removes_exactly_the_prefix() {
    let overlay = fill_sequential(1);
    let started = Instant::now();
    overlay.gc_upto(10, u64::MAX);
    let elapsed = started.elapsed();

    assert!(
        elapsed < LIMIT,
        "gc_upto of a 10-entry prefix in a {ENTRIES}-entry overlay took {elapsed:?}"
    );
    assert_eq!(overlay.len(), ENTRIES as usize - 10);
    assert_eq!(
        overlay.approx_bytes(),
        (ENTRIES as usize - 10) * ENTRY_BYTES
    );
    assert_eq!(overlay.get(seq_key(9).as_slice(), 10), None);
    assert_eq!(
        overlay.get(seq_key(10).as_slice(), 11),
        Some(Bytes::from_static(b"v"))
    );
    assert_eq!(
        overlay.get(seq_key(ENTRIES - 1).as_slice(), ENTRIES),
        Some(Bytes::from_static(b"v"))
    );
}

#[test]
fn gc_with_nothing_eligible_keeps_the_whole_overlay() {
    let overlay = fill_sequential(1);
    overlay.gc_upto(0, u64::MAX);
    assert_eq!(overlay.len(), ENTRIES as usize);
    let started = Instant::now();
    overlay.gc_upto(u64::MAX, 0);
    assert!(started.elapsed() < LIMIT);
    assert_eq!(overlay.len(), ENTRIES as usize);
}

#[test]
fn gc_of_thousand_entry_versions_cuts_at_a_version_boundary() {
    let overlay = fill_sequential(1_000);
    let started = Instant::now();
    overlay.gc_upto(50, u64::MAX);
    let elapsed = started.elapsed();

    assert!(
        elapsed < LIMIT,
        "gc_upto over 50 versions of 1000 entries took {elapsed:?}"
    );
    assert_eq!(overlay.len(), ENTRIES as usize - 50_000);
    assert_eq!(overlay.get(seq_key(49_999).as_slice(), 50), None);
    assert_eq!(
        overlay.get(seq_key(50_000).as_slice(), 51),
        Some(Bytes::from_static(b"v"))
    );
}
