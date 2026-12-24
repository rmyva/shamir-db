//! Hostile-input tests for on-disk segment recovery: torn, truncated,
//! bit-flipped, length-inflated and zeroed segment files must produce the
//! documented recovery result (typed error, tolerated tail, or refusal).

use std::io::Write;
use std::sync::Arc;
use std::time::Duration;

use shamir_storage::error::DbError;
use shamir_types::types::record_id::RecordId;
use tempfile::TempDir;

use crate::segment::frame_reader::MAX_FRAME_BYTES;
use crate::segment_set::SegmentSet;
use crate::wal_entry_v2::{WalEntryV2, WalOpV2, WAL_V2_MAGIC, WAL_V2_VERSION};
use crate::wal_segment::WalSegment;

use super::hostile_decoder_tests::hex_prefix;

/// Per-case wall-clock budget: a case above 30 seconds fails with its name.
const CASE_BUDGET: Duration = Duration::from_secs(30);
/// Replacement byte alphabet for deterministic single-byte flips.
const FLIP_BYTES: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Active,
    Sealed,
}

impl Mode {
    fn name(self) -> &'static str {
        match self {
            Mode::Active => "active",
            Mode::Sealed => "sealed",
        }
    }
}

// --- Seed helpers ---------------------------------------------------------

/// Deterministic entry (fixed started_at_ns; the crate's own encoder).
fn seed_entry(txn: u64, version: u64) -> WalEntryV2 {
    WalEntryV2 {
        txn_id: txn,
        repo_id_interned: 1,
        started_at_ns: 1000 + txn,
        commit_version: version,
        ops: vec![
            WalOpV2::Delete {
                table_id_interned: 5,
                rid: RecordId([txn as u8; 16]),
            },
            WalOpV2::CounterDelta {
                table_id_interned: 5,
                delta: txn as i64,
            },
        ],
        interner_delta: vec![],
        event: None,
    }
}

/// Minimal one-frame segment seed (tiny body so the flip suite can visit
/// every offset at every replacement byte cheaply).
fn minimal_entry() -> WalEntryV2 {
    WalEntryV2 {
        txn_id: 9,
        repo_id_interned: 1,
        started_at_ns: 1,
        commit_version: 1,
        ops: vec![],
        interner_delta: vec![],
        event: None,
    }
}

async fn write_segment(path: std::path::PathBuf, entries: &[WalEntryV2]) -> Vec<u8> {
    let payloads: Vec<Vec<u8>> = entries
        .iter()
        .map(|e| e.encode().expect("seed encode"))
        .collect();
    let max_version = entries.iter().map(|e| e.commit_version).max().unwrap_or(0);
    let seg = WalSegment::open(path.clone())
        .await
        .expect("seed segment open");
    seg.append_batch(Arc::new(payloads), max_version)
        .await
        .expect("seed append");
    seg.sync().await.expect("seed sync");
    drop(seg);
    std::fs::read(&path).expect("seed read-back")
}

/// Rewrites `bytes` to the case file, runs one recovery call inside a tokio
/// task (a panic becomes a reported JoinError), enforces the time budget via
/// `tokio::time::timeout` (a real hang fails the case by timeout — the
/// underlying `spawn_blocking` closure, if any, can be detected but not
/// killed and keeps running: disclosed limitation) and reports name /
/// offset / byte / input hex on any failure.
async fn run_recovery(
    name: &str,
    offset: usize,
    byte: u8,
    dir: &TempDir,
    bytes: &[u8],
    mode: Mode,
) -> Result<Vec<WalEntryV2>, DbError> {
    let path = dir.path().join("case.wal");
    let mut f = std::fs::File::create(&path).expect("case file create");
    f.write_all(bytes).expect("case file write");
    drop(f);
    let seg = WalSegment::open(path.clone())
        .await
        .expect("case segment open");
    let ctx = format!(
        "case {name} offset {offset} byte {byte:#04x} ({}); input hex {}",
        mode.name(),
        hex_prefix(bytes)
    );
    let joined = tokio::time::timeout(
        CASE_BUDGET,
        tokio::spawn(async move {
            match mode {
                Mode::Active => seg.replay().await,
                Mode::Sealed => seg.replay_sealed().await,
            }
        }),
    )
    .await;
    match joined {
        Ok(Ok(res)) => res,
        Ok(Err(e)) => panic!("{ctx} panicked: {e}"),
        Err(_) => panic!(
            "{ctx} exceeded the 30s budget and was still running (hang); \
             the underlying spawn_blocking closure cannot be killed and keeps running"
        ),
    }
}

async fn run_repair(name: &str, dir: &TempDir, bytes: &[u8]) -> bool {
    let path = dir.path().join("case.wal");
    std::fs::write(&path, bytes).expect("case file write");
    let seg = WalSegment::open(path.clone())
        .await
        .expect("case segment open");
    let ctx = format!(
        "case {name} offset n/a byte n/a; input hex {}",
        hex_prefix(bytes)
    );
    let joined = tokio::time::timeout(
        CASE_BUDGET,
        tokio::spawn(async move { seg.repair_torn_tail().await }),
    )
    .await;
    match joined {
        Ok(Ok(res)) => res.is_ok(),
        Ok(Err(e)) => panic!("{ctx} repair panicked: {e}"),
        Err(_) => panic!(
            "{ctx} repair exceeded the 30s budget and was still running (hang); \
             the underlying spawn_blocking closure cannot be killed and keeps running"
        ),
    }
}

fn is_prefix_of(got: &[WalEntryV2], seeds: &[WalEntryV2]) -> bool {
    got.len() <= seeds.len() && got.iter().zip(seeds).all(|(a, b)| a == b)
}

/// Frame end offsets of an intact segment (its authoritative frame layout).
fn frame_ends(bytes: &[u8]) -> Vec<usize> {
    let mut ends = Vec::new();
    let mut off = 0usize;
    while off + 8 <= bytes.len() {
        let len = u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]]);
        let end = off + 8 + len as usize;
        if end > bytes.len() {
            break;
        }
        ends.push(end);
        off = end;
    }
    ends
}

// --- Truncation suite: every proper prefix --------------------------------

#[tokio::test]
async fn hostile_replay_truncation_points() {
    let dir = TempDir::new().unwrap();
    let seeds = [seed_entry(1, 1), seed_entry(2, 2), seed_entry(3, 3)];
    let path = dir.path().join("seed.wal");
    let full = write_segment(path, &seeds).await;
    let ends = frame_ends(&full);
    for plen in 0..=full.len() {
        let input = &full[..plen];
        let expected = ends.iter().filter(|&&e| e <= plen).count();
        let case = format!("truncation-{plen}");
        for mode in [Mode::Active, Mode::Sealed] {
            let res = run_recovery(&case, plen, 0, &dir, input, mode).await;
            match (mode, res) {
                (Mode::Active, Ok(entries)) => {
                    assert!(
                        entries.len() == expected && is_prefix_of(&entries, &seeds),
                        "case {case} active: replayed {} entries, expected the {expected} fully-contained frames; input hex {}",
                        entries.len(),
                        hex_prefix(input)
                    );
                }
                (Mode::Active, Err(_)) => panic!("case {case}: clean tail truncation must be tolerated by active replay; input hex {}", hex_prefix(input)),
                (Mode::Sealed, Ok(entries)) => {
                    // Sealed accepts ONLY prefixes that end exactly on a
                    // frame boundary (a fully valid sealed segment); any
                    // partial tail frame is a loud error.
                    let aligned = plen == 0 || ends.contains(&plen);
                    assert!(
                        aligned
                            && entries.len() == expected
                            && is_prefix_of(&entries, &seeds),
                        "case {case} sealed: unexpected accept of {} entries at {plen}; input hex {}",
                        entries.len(),
                        hex_prefix(input)
                    );
                }
                (Mode::Sealed, Err(_)) => {
                    let aligned = plen == 0 || ends.contains(&plen);
                    assert!(!aligned, "case {case}: sealed replay rejected a frame-aligned prefix; input hex {}", hex_prefix(input));
                }
            }
        }
        // Repair: only a tolerated tail is truncated; keep the assertion
        // typed (either outcome is legal) and verify no unbounded growth.
        if run_repair(&case, &dir, input).await {
            let repaired = std::fs::metadata(dir.path().join("case.wal"))
                .unwrap()
                .len() as usize;
            assert!(
                repaired <= plen,
                "case {case}: repair grew the file; input hex {}",
                hex_prefix(input)
            );
        }
    }
}

// --- Bit-flip suite: every offset of the first frame ----------------------

#[tokio::test]
async fn hostile_replay_first_frame_flips() {
    let dir = TempDir::new().unwrap();
    let seeds = [minimal_entry()];
    let path = dir.path().join("seed.wal");
    let full = write_segment(path, &seeds).await;
    let ends = frame_ends(&full);
    let first_end = ends[0];
    for offset in 0..first_end {
        for byte in FLIP_BYTES {
            let mut input = full.clone();
            if input[offset] == byte {
                // Not a mutation: the frame stays valid.
                continue;
            }
            input[offset] = byte;
            let len = u32::from_le_bytes([input[0], input[1], input[2], input[3]]) as u64;
            let over_cap = len > MAX_FRAME_BYTES as u64;
            let case = format!("flip-{offset}-{byte:#04x}");
            for mode in [Mode::Active, Mode::Sealed] {
                let res = run_recovery(&case, offset, byte, &dir, &input, mode).await;
                if let Ok(entries) = res {
                    assert!(
                        is_prefix_of(&entries, &seeds),
                        "case {case} {}: replayed non-prefix entries; input hex {}",
                        mode.name(),
                        hex_prefix(&input)
                    );
                }
            }
            if !over_cap && offset >= 4 {
                // Payload/CRC flips leave a complete CRC-bad tail frame:
                // repair must truncate the whole (single-frame) segment.
                if run_repair(&case, &dir, &input).await {
                    let repaired = std::fs::metadata(dir.path().join("case.wal"))
                        .unwrap()
                        .len();
                    assert_eq!(
                        repaired,
                        0,
                        "case {case}: repair kept {repaired} bytes of a CRC-bad tail; input hex {}",
                        hex_prefix(&input)
                    );
                }
            } else if over_cap {
                // Above the cap neither replay nor repair may truncate data.
                assert!(!run_repair(&case, &dir, &input).await);
                assert_eq!(
                    std::fs::metadata(dir.path().join("case.wal"))
                        .unwrap()
                        .len(),
                    input.len() as u64,
                    "case {case}: repair must not truncate an over-cap frame; input hex {}",
                    hex_prefix(&input)
                );
            }
        }
    }
}

// --- Inflated length fields ------------------------------------------------

#[tokio::test]
async fn hostile_replay_inflated_lengths() {
    let dir = TempDir::new().unwrap();
    let seeds = [seed_entry(1, 1), seed_entry(2, 2)];
    let path = dir.path().join("seed.wal");
    let full = write_segment(path, &seeds).await;
    let cap = MAX_FRAME_BYTES as u64;
    let declared: [u64; 5] = [cap, cap + 1, u32::MAX as u64, 0, 1];
    for (i, value) in declared.into_iter().enumerate() {
        let mut input = full.clone();
        input[0..4].copy_from_slice(&(value as u32).to_le_bytes());
        let case = format!("inflated-{i}-len-{value}");
        let remaining = input.len() as u64;
        for mode in [Mode::Active, Mode::Sealed] {
            let res = run_recovery(&case, 0, input[0], &dir, &input, mode).await;
            match (value, res) {
                // Above cap: loud typed error in both modes (frame_reader.rs).
                (v, Err(_)) if v > cap => {}
                (v, Ok(_)) if v > cap => panic!(
                    "case {case} {}: frame above the cap was accepted; input hex {}",
                    mode.name(),
                    hex_prefix(&input)
                ),
                // Below the bytes present: tolerated incomplete tail in the
                // active mode, loud error in the sealed mode.
                (v, Ok(entries)) if v + 8 > remaining => {
                    assert!(
                        mode == Mode::Active && is_prefix_of(&entries, &seeds),
                        "case {case} {}: sealed replay accepted an incomplete tail; input hex {}",
                        mode.name(),
                        hex_prefix(&input)
                    );
                }
                (v, Err(_)) if v + 8 > remaining => {
                    assert!(
                        mode == Mode::Sealed,
                        "case {case}: active replay must tolerate an incomplete tail; input hex {}",
                        hex_prefix(&input)
                    );
                }
                // Ambiguous resync (declared 0 / complete short frame): any
                // typed outcome is accepted, never a panic or a hang.
                (_, Ok(entries)) => assert!(
                    is_prefix_of(&entries, &seeds),
                    "case {case} {}: replayed non-prefix entries after resync; input hex {}",
                    mode.name(),
                    hex_prefix(&input)
                ),
                (_, Err(_)) => {}
            }
        }
    }
}

// --- Zeroed tail -----------------------------------------------------------

#[tokio::test]
async fn hostile_replay_zeroed_tail() {
    let dir = TempDir::new().unwrap();
    let seeds = [seed_entry(1, 1), seed_entry(2, 2), seed_entry(3, 3)];
    let path = dir.path().join("seed.wal");
    let full = write_segment(path, &seeds).await;
    let ends = frame_ends(&full);

    // Case A: last frame payload+CRC zeroed — a complete CRC-bad TAIL frame.
    // Active tolerates it (prefix), sealed refuses, repair truncates it.
    {
        let mut input = full.clone();
        for b in &mut input[ends[1] + 4..] {
            *b = 0;
        }
        let case = "zeroed-last-frame";
        let active = run_recovery(case, ends[1], 0, &dir, &input, Mode::Active).await;
        assert!(
            matches!(&active, Ok(e) if is_prefix_of(e, &seeds[..2])),
            "case {case}: active replay must keep the intact prefix; input hex {}",
            hex_prefix(&input)
        );
        assert!(
            run_recovery(case, ends[1], 0, &dir, &input, Mode::Sealed)
                .await
                .is_err(),
            "case {case}: sealed replay must reject a CRC-bad tail frame; input hex {}",
            hex_prefix(&input)
        );
        assert!(run_repair(case, &dir, &input).await);
        let repaired = std::fs::metadata(dir.path().join("case.wal"))
            .unwrap()
            .len();
        assert_eq!(
            repaired,
            ends[1] as u64,
            "case {case}: repair boundary; input hex {}",
            hex_prefix(&input)
        );
    }

    // Case B: a MIDDLE frame zeroed — corruption, not a tail. Active replay
    // discards the (possibly valid) suffix, sealed is loud, repair must
    // refuse to truncate.
    {
        let mut input = full.clone();
        for b in &mut input[ends[0] + 4..ends[1]] {
            *b = 0;
        }
        let case = "zeroed-middle-frame";
        let active = run_recovery(case, ends[0], 0, &dir, &input, Mode::Active).await;
        assert!(
            matches!(&active, Ok(e) if is_prefix_of(e, &seeds[..1])),
            "case {case}: active replay must stop at the corrupt frame; input hex {}",
            hex_prefix(&input)
        );
        assert!(
            run_recovery(case, ends[0], 0, &dir, &input, Mode::Sealed)
                .await
                .is_err(),
            "case {case}: sealed replay must reject a corrupt middle frame; input hex {}",
            hex_prefix(&input)
        );
        assert!(!run_repair(case, &dir, &input).await);
        assert_eq!(
            std::fs::metadata(dir.path().join("case.wal"))
                .unwrap()
                .len(),
            input.len() as u64,
            "case {case}: repair must not truncate a non-tail corrupt frame; input hex {}",
            hex_prefix(&input)
        );
    }

    // Case C: zero everything after each quarter — typed outcome, no panic.
    for q in [full.len() / 4, full.len() / 2, full.len() * 3 / 4] {
        let mut input = full.clone();
        for b in &mut input[q..] {
            *b = 0;
        }
        let case = format!("zeroed-suffix-{q}");
        for mode in [Mode::Active, Mode::Sealed] {
            let res = run_recovery(&case, q, 0, &dir, &input, mode).await;
            if let Ok(entries) = res {
                assert!(
                    is_prefix_of(&entries, &seeds),
                    "case {case}: replayed non-prefix entries; input hex {}",
                    hex_prefix(&input)
                );
            }
        }
    }
}

// --- Two segments out of order ---------------------------------------------

#[tokio::test]
async fn hostile_replay_segments_out_of_order() {
    let dir = TempDir::new().unwrap();
    let seeds_a = [seed_entry(1, 1)];
    let seeds_b = [seed_entry(2, 2), seed_entry(3, 3)];
    let path_a = dir.path().join("00000000.wal");
    let path_b = dir.path().join("00000001.wal");
    let bytes_a = write_segment(path_a.clone(), &seeds_a).await;
    let bytes_b = write_segment(path_b.clone(), &seeds_b).await;
    // Swap contents so the higher-numbered (older-by-name) file holds the
    // newer entries: recovery must still replay each file intact.
    std::fs::write(&path_a, &bytes_b).unwrap();
    std::fs::write(&path_b, &bytes_a).unwrap();
    for (name, bytes, seeds) in [
        ("ooo-low", bytes_b.as_slice(), seeds_b.as_slice()),
        ("ooo-high", bytes_a.as_slice(), seeds_a.as_slice()),
    ] {
        let seg = WalSegment::open(dir.path().join(if name == "ooo-low" {
            path_a.clone()
        } else {
            path_b.clone()
        }))
        .await
        .unwrap();
        let ctx = format!(
            "case {name} offset n/a byte n/a; input hex {}",
            hex_prefix(bytes)
        );
        let joined =
            tokio::time::timeout(CASE_BUDGET, tokio::spawn(async move { seg.replay().await }))
                .await;
        let entries = match joined {
            Ok(Ok(res)) => res.expect("out-of-order replay is not corruption"),
            Ok(Err(e)) => panic!("{ctx} replay task panicked: {e}"),
            Err(_) => panic!("{ctx} replay exceeded the 30s budget (hang)"),
        };
        assert_eq!(
            &entries[..],
            seeds,
            "case {name}: entry mismatch; input hex {}",
            hex_prefix(bytes)
        );
    }
    let set = SegmentSet::open(dir.path().to_path_buf(), u64::MAX).await;
    assert!(set.is_ok(), "SegmentSet::open failed on swapped segments");
}

// --- Valid CRC, undecodable body -------------------------------------------

#[tokio::test]
async fn hostile_replay_undecodable_body_valid_crc() {
    let dir = TempDir::new().unwrap();
    let body = minimal_entry().encode().unwrap();
    let mut payload = Vec::new();
    payload.extend_from_slice(&WAL_V2_MAGIC);
    payload.push(WAL_V2_VERSION);
    payload.extend_from_slice(&body[..body.len() / 2]);
    let mut input = Vec::new();
    input.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    input.extend_from_slice(&payload);
    input.extend_from_slice(&crc32fast::hash(&payload).to_le_bytes());
    let case = "undecodable-body";
    // Active AND sealed: a CRC-valid frame with an undecodable body is a
    // loud corruption error (wal_segment.rs replay pushes decode(...)?).
    assert!(
        run_recovery(case, 0, 0, &dir, &input, Mode::Active)
            .await
            .is_err(),
        "case {case}: active replay must reject a CRC-valid undecodable body; input hex {}",
        hex_prefix(&input)
    );
    assert!(
        run_recovery(case, 0, 0, &dir, &input, Mode::Sealed)
            .await
            .is_err(),
        "case {case}: sealed replay must reject a CRC-valid undecodable body; input hex {}",
        hex_prefix(&input)
    );
    // Repair sees a CRC-clean complete frame and must not truncate anything.
    assert!(run_repair(case, &dir, &input).await);
    assert_eq!(
        std::fs::metadata(dir.path().join("case.wal"))
            .unwrap()
            .len(),
        input.len() as u64,
        "case {case}: repair must not truncate a CRC-clean complete frame; input hex {}",
        hex_prefix(&input)
    );
}
