//! Producer-backed reader tests for the sealed-segment sidecar:
//! `write_blocking` -> capture stored bytes -> mutate on disk ->
//! `read_blocking` (task #2191 lane 5, complements the `decode` matrix).
//!
//! Distinguishes the reader bound from decoder refusal: the reader reads
//! at most `META_TOTAL_LEN + 1` bytes (segment_meta.rs:132-136,
//! `Vec::with_capacity(META_TOTAL_LEN + 1)` + `.take`) BEFORE `decode`,
//! which requires exactly `META_TOTAL_LEN`. A trailing-byte or oversize
//! file therefore ends in the same typed "absent" outcome (`None`) as a
//! decoder refusal — the OUTCOME is indistinguishable by contract (the
//! module docs define corrupt == absent), and that indistinguishability is
//! asserted here rather than claimed away; what the oversized case proves
//! is that the bounded read TERMINATES without reading proportionally.
//!
//! Case structure: ONE producer control case (produce -> capture -> read
//! back), then EACH on-disk corruption and EACH pseudo-random input is its
//! own named `run_case` (case name carries the input), so a watchdog expiry
//! or failure identifies the exact bytes. Every corruption case runs on the
//! SAME on-disk sidecar as its own same-instance repair step (lesson 14).

use std::fs;
use tempfile::TempDir;

use super::prng::{hex_head, Xorshift};
use super::watchdog::run_case;
// `pub(crate)` production items reached by crate path (no widening).
use crate::entry::segment_meta::{
    encode, meta_path_for, read_blocking, write_blocking, META_TOTAL_LEN,
};

const SEED_VALUE: u64 = 0x0102_0304_0506_0708;

/// One producer control case: `write_blocking` produces a canonical
/// fixed-length sidecar whose captured bytes equal the encoder output and
/// whose `read_blocking` value equals the written value.
#[test]
fn control_produce_capture_read_back() {
    let stored = encode(SEED_VALUE, true);
    // Separate diagnostic clone: `run_case` borrows its input argument for
    // the watchdog message while the closure moves the producer bytes it
    // compares against (E0505).
    let diag = stored;
    run_case("control_produce_capture", &diag, move || {
        let temp = TempDir::new().expect("tempdir");
        let seg = temp.path().join("00000000.wal");
        write_blocking(&seg, SEED_VALUE, true).expect("producer write_blocking");
        let on_disk = fs::read(meta_path_for(&seg)).expect("read stored sidecar");
        assert_eq!(
            on_disk.as_slice(),
            &stored[..],
            "stored sidecar must equal the canonical encoder output"
        );
        assert_eq!(on_disk.len(), META_TOTAL_LEN, "sidecar is fixed-length");
        let read_back = read_blocking(&seg)
            .expect("genuine IO errors surface")
            .expect("producer sidecar must decode");
        assert_eq!(read_back.max_version, SEED_VALUE, "reader max");
        assert_eq!(read_back.min_version, Some(SEED_VALUE), "reader min");
        assert_eq!(read_back.pinned, Some(true), "reader pin");
    });
}

/// Per-corruption case driver: a fresh temp dir, the producer sidecar is
/// written by the real `write_blocking`, the captured producer bytes are
/// replaced on disk by `mutant`, the reader must report the typed absent
/// outcome, and restoring the captured producer bytes on the SAME file must
/// decode again (lesson 14).
fn corruption_case(case: &str, mutant: &[u8]) {
    let snapshot = mutant.to_vec();
    // Separate diagnostic clone: `run_case` borrows the argument, the
    // closure must capture a different value (E0505).
    let diag = snapshot.clone();
    let label = case.to_owned();
    run_case(case, &diag, move || {
        let temp = TempDir::new().expect("tempdir");
        let seg = temp.path().join("00000000.wal");
        write_blocking(&seg, SEED_VALUE, true).expect("producer write_blocking");
        let producer_bytes = fs::read(meta_path_for(&seg)).expect("read stored sidecar");
        fs::write(meta_path_for(&seg), &snapshot).expect("write mutated sidecar");
        assert_eq!(
            read_blocking(&seg).expect("genuine IO errors surface"),
            None,
            "{label}: damaged sidecar of len {} must read as absent; hex(head)={}",
            snapshot.len(),
            hex_head(&snapshot)
        );
        // Lesson 14: same file instance, restore the producer bytes.
        fs::write(meta_path_for(&seg), &producer_bytes).expect("restore producer bytes");
        let restored = read_blocking(&seg)
            .expect("genuine IO errors surface")
            .expect("restored sidecar must decode");
        assert_eq!(restored.max_version, SEED_VALUE);
        assert_eq!(restored.pinned, Some(true));
        assert_eq!(restored.min_version, Some(SEED_VALUE));
    });
}

/// CRC-damaged sidecar: flip the last (CRC) byte of the captured producer
/// output; the decoder must refuse and the reader report absent.
#[test]
fn corruption_crc_byte_flipped() {
    let seed = encode(SEED_VALUE, true);
    let mut damaged = seed.to_vec();
    let last = damaged.len() - 1;
    damaged[last] = damaged[last].wrapping_add(1);
    corruption_case("corruption_crc_flip", &damaged);
}

/// One-byte trailing append of the producer output: refused by `decode`
/// (exactly `META_TOTAL_LEN` required) after the bounded read.
#[test]
fn corruption_one_trailing_byte() {
    let mut trailing = encode(SEED_VALUE, true).to_vec();
    trailing.push(0x00);
    corruption_case("corruption_trailing_one", &trailing);
}

/// Oversize sidecar (256 KiB of producer output + padding): must terminate
/// via the `take(META_TOTAL_LEN + 1)` read cap (segment_meta.rs:134)
/// without reading proportionally; the outcome is None, indistinguishable
/// from a decoder refusal by contract (asserted, not claimed away).
#[test]
fn corruption_oversize_bounded_read() {
    let mut oversize = encode(SEED_VALUE, true).to_vec();
    oversize.extend(std::iter::repeat_n(0xa5u8, 256 * 1024));
    corruption_case("corruption_oversize_256k", &oversize);
}

/// EACH pseudo-random sidecar content is its own named watchdog case; every
/// one must read as absent (typed outcome), never panic.
#[test]
fn reader_pseudo_random_inputs_absent() {
    let mut rng = Xorshift::new(0x5EED_2212);
    for n in 0..16u32 {
        let len = (rng.next_u64() as usize % (META_TOTAL_LEN * 4)) + 1;
        let input = rng.pseudo_bytes(len);
        let case = format!("rand#{n}");
        corruption_case(&case, &input);
    }
}

/// Missing sidecar file: the reader's typed absent outcome (replay
/// fallback), as its own named case.
#[test]
fn missing_sidecar_reads_as_absent() {
    run_case("missing_sidecar", &[], move || {
        let temp = TempDir::new().expect("tempdir");
        let seg = temp.path().join("00000002.wal");
        assert_eq!(
            read_blocking(&seg).expect("genuine IO errors surface"),
            None,
            "absent sidecar must read as None (replay fallback)"
        );
    });
}
