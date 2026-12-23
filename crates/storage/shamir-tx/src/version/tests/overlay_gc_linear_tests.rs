//! Complexity guard for `VersionedOverlay::gc_upto` (task #2141, ported onto
//! the #681 range-split scan stack as task #362).
//!
//! The CI harness measured the overlay GC at 19.2 s / 155.1 s / 1,727.9 s for
//! 20k / 40k / 80k entries (about cubic): a per-entry reseek after the cursor
//! key was erased is a failed predecessor search in `scc`. These guards run
//! the cases that were super-linear with a 20 s monotonic limit; the old code
//! needs hours at 100k, the single-pass capture needs well under a second.
//!
//! Ordering note (#681 contract): `gc_candidates` visits the version-major
//! prefix in ascending `(version, key)` order via one `range` pass; the
//! key-major read path and the range-split snapshot streams keep their
//! ascending key-ordered output contract and are unaffected by the GC
//! capture-then-erase rewrite.

use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use bytes::Bytes;
use shamir_storage::types::RecordKey;

use crate::version::versioned_overlay::VersionedOverlay;

const ENTRIES: u64 = 100_000;
const LIMIT: Duration = Duration::from_secs(20);
const KEY_BYTES: usize = 16;
const ENTRY_OVERHEAD: usize = 64;
const ENTRY_BYTES: usize = KEY_BYTES + 1 + ENTRY_OVERHEAD;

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
    // Sentinel exactly ONE version above the cut threshold: the retained
    // boundary the cut must preserve.
    let sentinel = seq_key(ENTRIES);
    overlay.insert(sentinel.clone(), ENTRIES + 1, Bytes::from_static(b"keep"));
    assert_eq!(overlay.len(), ENTRIES as usize + 1);

    // Phase markers print only if the test fails (libtest capture).
    eprintln!(
        "phase 1/3: setup done, {} entries, cut starting",
        overlay.len()
    );
    let overlay = Arc::new(overlay);
    let worker = Arc::clone(&overlay);
    let (done_tx, done_rx) = mpsc::channel();
    let started = Instant::now();
    let cut = thread::spawn(move || {
        worker.gc_upto(ENTRIES, u64::MAX);
        let _ = done_tx.send(());
    });
    // The watchdog fires while the cut is still running, so a stuck cut is
    // named as such even if the runner would otherwise kill the process.
    match done_rx.recv_timeout(LIMIT) {
        Ok(()) => {}
        Err(RecvTimeoutError::Timeout) => panic!(
            "TIMEOUT (cut still running, correctness not evaluated): gc_upto of \
             {ENTRIES} entries did not return within {LIMIT:?}"
        ),
        Err(RecvTimeoutError::Disconnected) => {
            cut.join().expect("gc_upto panicked during the cut");
            panic!("cut thread ended without reporting completion");
        }
    }
    cut.join().expect("gc_upto panicked during the cut");
    let elapsed = started.elapsed();
    eprintln!("phase 2/3: cut returned in {elapsed:?}, checking correctness");

    // Finding 1 — cut CORRECTNESS is asserted first and independently: the
    // removed count and the retained boundary must be exact, or the failure
    // names an incorrect cut (not a timeout).
    let removed = ENTRIES as usize + 1 - overlay.len();
    assert_eq!(
        removed, ENTRIES as usize,
        "INCORRECT CUT: removed {removed} of {ENTRIES} eligible entries"
    );
    assert_eq!(overlay.len(), 1, "INCORRECT CUT: retained count != 1");
    assert_eq!(
        overlay.get(sentinel.as_slice(), ENTRIES + 1),
        Some(Bytes::from_static(b"keep")),
        "INCORRECT CUT: retained boundary entry at threshold + 1 was removed"
    );
    assert_eq!(
        overlay.get(keys[0].as_slice(), 1),
        None,
        "INCORRECT CUT: known eligible key survived the cut"
    );
    assert_eq!(
        overlay.approx_bytes(),
        KEY_BYTES + "keep".len() + ENTRY_OVERHEAD,
        "INCORRECT CUT: byte accounting does not match the single retained \
         boundary entry after removing {removed} entries"
    );

    // Finding 2 — TIMING is asserted separately, after correctness: an
    // overrun reports a timeout with the measured elapsed, never an
    // incorrect-cut verdict.
    assert!(
        elapsed < LIMIT,
        "TIMEOUT (cut was correct: removed {removed} entries, boundary \
         retained): gc_upto of {ENTRIES} entries took {elapsed:?}, limit {LIMIT:?}"
    );

    // Reinsertion / idempotence: the reinserted eligible entry is reclaimed
    // by a recut through the same threshold while the boundary survives; a
    // final cut through the sentinel's version removes it too.
    eprintln!("phase 3/3: correctness and timing held, reinsertion recut");
    overlay.insert(keys[0].clone(), 1, Bytes::from_static(b"again"));
    assert_eq!(overlay.len(), 2);
    assert_eq!(
        overlay.get(keys[0].as_slice(), 1),
        Some(Bytes::from_static(b"again"))
    );
    overlay.gc_upto(ENTRIES, u64::MAX);
    overlay.gc_upto(ENTRIES, u64::MAX);
    assert_eq!(overlay.len(), 1);
    assert_eq!(
        overlay.get(sentinel.as_slice(), ENTRIES + 1),
        Some(Bytes::from_static(b"keep"))
    );
    overlay.gc_upto(ENTRIES + 1, u64::MAX);
    assert_eq!(overlay.len(), 0);
    assert_eq!(overlay.approx_bytes(), 0);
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
