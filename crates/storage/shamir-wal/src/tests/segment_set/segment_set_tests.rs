use std::fs::OpenOptions;
use std::io::Write;
use std::sync::Arc;

use shamir_types::types::record_id::RecordId;
use tempfile::TempDir;

use crate::segment_set::SegmentSet;
use crate::wal_entry_v2::{WalEntryV2, WalOpV2};
use crate::wal_group_commit::{WalDurability, WalGroupCommit};
use crate::wal_segment::WalSegment;
use crate::wal_sink::WalSink;

fn rid(n: u8) -> RecordId {
    let mut a = [0u8; 16];
    a[15] = n;
    RecordId(a)
}

fn entry(txn_id: u64, commit_version: u64) -> WalEntryV2 {
    WalEntryV2::new(
        txn_id,
        7,
        vec![WalOpV2::Delete {
            table_id_interned: 7,
            rid: rid(txn_id as u8),
        }],
    )
    .with_commit_version(commit_version)
}

/// Count `*.wal` segment files currently on disk in `dir`.
fn seg_file_count(dir: &std::path::Path) -> usize {
    std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| {
            e.file_name()
                .to_str()
                .map(|n| n.ends_with(".wal"))
                .unwrap_or(false)
        })
        .count()
}

#[tokio::test]
async fn rotation_on_size() {
    let dir = TempDir::new().unwrap();
    // Tiny max_bytes so a couple of appends force several rotations.
    let set = SegmentSet::open(dir.path().to_path_buf(), 64)
        .await
        .unwrap();

    for i in 1..=10u64 {
        set.append_batch(vec![entry(i, i).encode().unwrap()], i)
            .await
            .unwrap();
    }

    let files = seg_file_count(dir.path());
    assert!(
        files > 1,
        "expected rotation to produce >1 segment file, got {files}"
    );
}

#[tokio::test]
async fn replay_across_segments_is_identical() {
    let entries: Vec<WalEntryV2> = (1..=12u64).map(|i| entry(i, i)).collect();

    // (a) Segmented set with a tiny threshold → many rotations.
    let seg_dir = TempDir::new().unwrap();
    let set = SegmentSet::open(seg_dir.path().to_path_buf(), 48)
        .await
        .unwrap();
    for e in &entries {
        set.append_batch(vec![e.encode().unwrap()], e.commit_version)
            .await
            .unwrap();
    }
    let set_replay = set.replay().await.unwrap();

    // (b) Single segment with the exact same data in the exact same order.
    let single_dir = TempDir::new().unwrap();
    let single = WalSegment::open(single_dir.path().join("single.wal"))
        .await
        .unwrap();
    for e in &entries {
        single
            .append_batch(Arc::new(vec![e.encode().unwrap()]), e.commit_version)
            .await
            .unwrap();
    }
    let single_replay = single.replay().await.unwrap();

    assert_eq!(set_replay.len(), entries.len());
    assert_eq!(
        set_replay, single_replay,
        "segmented replay must be byte-identical to a single segment"
    );
    // And identical to the source order.
    assert_eq!(set_replay, entries);
}

#[tokio::test]
async fn truncate_drops_drained_keeps_undrained() {
    let dir = TempDir::new().unwrap();
    // Small threshold so each append seals quickly and we get several sealed.
    let set = SegmentSet::open(dir.path().to_path_buf(), 32)
        .await
        .unwrap();

    // Versions strictly increasing 10,20,...,80. Each append rotates.
    for k in 1..=8u64 {
        let v = k * 10;
        set.append_batch(vec![entry(k, v).encode().unwrap()], v)
            .await
            .unwrap();
    }

    let before = set.replay().await.unwrap();
    assert_eq!(before.len(), 8);

    // Truncate below 45 → sealed segments with max_version 10,20,30,40 go;
    // 50,60,70 sealed survive, 80 is in the active segment.
    let deleted = set.truncate_below(45).await.unwrap();
    assert!(deleted >= 1, "expected at least one sealed segment dropped");

    let after = set.replay().await.unwrap();
    let versions: Vec<u64> = after.iter().map(|e| e.commit_version).collect();
    // Every surviving record has version > 45 (the drained ones are gone).
    assert!(
        versions.iter().all(|&v| v > 45),
        "drained (v<=45) records must be gone, got {versions:?}"
    );
    // The undrained tail is intact and ordered.
    assert_eq!(versions, vec![50, 60, 70, 80]);
}

#[tokio::test]
async fn truncate_never_drops_active() {
    let dir = TempDir::new().unwrap();
    // Large threshold → NO rotation; every record lives in the single active
    // segment. truncate_below(MAX) must therefore drop NOTHING (the active
    // segment is never deletable, even though all its versions are "drained").
    let set = SegmentSet::open(dir.path().to_path_buf(), 1 << 20)
        .await
        .unwrap();

    for k in 1..=5u64 {
        let v = k * 10;
        set.append_batch(vec![entry(k, v).encode().unwrap()], v)
            .await
            .unwrap();
    }

    // An absurdly large durable_version: every version is "drained", but the
    // active segment must NEVER be deleted — zero deletions expected.
    let deleted = set.truncate_below(u64::MAX).await.unwrap();
    assert_eq!(deleted, 0, "active segment must never be truncated");

    let after = set.replay().await.unwrap();
    let versions: Vec<u64> = after.iter().map(|e| e.commit_version).collect();
    assert_eq!(
        versions,
        vec![10, 20, 30, 40, 50],
        "all active-segment records survive truncate_below(MAX)"
    );
    // The active file is physically present.
    assert!(seg_file_count(dir.path()) >= 1);
}

#[tokio::test]
async fn truncate_keeps_active_with_sealed_present() {
    let dir = TempDir::new().unwrap();
    // Threshold admits one frame but rotates on the next, so a sealed segment
    // forms while the trailing record stays in a fresh active. Both ends come
    // from the REAL frame size — `[u32 len LE][payload][u32 crc32 LE]` is the
    // encoder payload plus 8 bytes — because the rotated-on boundary is
    // `bytes_written >= max_bytes`: two frames must reach it, one must not.
    let frame_len = entry(0, 0).encode().unwrap().len() as u64 + 8;
    let max_bytes = frame_len * 2 - 1;
    let set = SegmentSet::open(dir.path().to_path_buf(), max_bytes)
        .await
        .unwrap();
    assert!(
        frame_len < max_bytes && frame_len * 2 > max_bytes,
        "test threshold assumption broke: frame={frame_len}, max_bytes={max_bytes}"
    );

    for k in 1..=3u64 {
        let v = k * 10;
        set.append_batch(vec![entry(k, v).encode().unwrap()], v)
            .await
            .unwrap();
    }
    // After 3 appends the first two frames crossed the threshold: records 1+2
    // are sealed, record 3 is the active tail.
    assert!(
        seg_file_count(dir.path()) >= 2,
        "expected a sealed + active split"
    );

    // Truncate everything: sealed (v=10,20) drained & deletable; the active
    // record (v=30) must survive even though 30 <= MAX.
    set.truncate_below(u64::MAX).await.unwrap();
    let after = set.replay().await.unwrap();
    assert_eq!(
        after.iter().map(|e| e.commit_version).collect::<Vec<_>>(),
        vec![30],
        "only the active-segment record survives; sealed are dropped"
    );
}

#[tokio::test]
async fn truncate_pins_v0_segment() {
    let dir = TempDir::new().unwrap();
    let set = SegmentSet::open(dir.path().to_path_buf(), 32)
        .await
        .unwrap();

    // First sealed segment: all commit_version == 0 (a pin, I5).
    set.append_batch(vec![entry(1, 0).encode().unwrap()], 0)
        .await
        .unwrap();
    // Force it to seal by writing more so it rotates.
    set.append_batch(vec![entry(2, 0).encode().unwrap()], 0)
        .await
        .unwrap();
    // A later versioned record so we have a non-trivial set.
    set.append_batch(vec![entry(3, 100).encode().unwrap()], 100)
        .await
        .unwrap();

    let before = set.replay().await.unwrap();
    assert_eq!(before.len(), 3);

    assert!(!set.has_truncatable(u64::MAX));
    assert_eq!(set.truncation_lag_versions(u64::MAX), 0);
    // The first segment's v=0 pin also keeps the later v=100 segment from
    // being removed as an isolated candidate.
    set.truncate_below(u64::MAX).await.unwrap();

    assert!(set.sealed_retained_bytes().await.unwrap() > 0);
    assert!(!set.has_truncatable(u64::MAX));
    assert_eq!(set.truncation_lag_versions(u64::MAX), 0);
    assert_eq!(set.sealed_bytes_between(1, u64::MAX), 0);

    let after = set.replay().await.unwrap();
    // The front pin blocks all later sealed segments; a retention pass is a
    // prefix operation, not an independent per-segment eligibility sweep.
    assert_eq!(after.len(), 3);
    let v0_count = after.iter().filter(|e| e.commit_version == 0).count();
    assert!(
        v0_count >= 1,
        "v=0 (pinned) records must survive truncate_below(MAX), got {:?}",
        after.iter().map(|e| e.commit_version).collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn open_recovers_existing_segments() {
    let dir = TempDir::new().unwrap();

    let entries: Vec<WalEntryV2> = (1..=9u64).map(|i| entry(i, i * 10)).collect();
    {
        let set = SegmentSet::open(dir.path().to_path_buf(), 40)
            .await
            .unwrap();
        for e in &entries {
            set.append_batch(vec![e.encode().unwrap()], e.commit_version)
                .await
                .unwrap();
        }
        set.sync().await.unwrap();
        // Drop the set — reopen the same directory.
    }

    let reopened = SegmentSet::open(dir.path().to_path_buf(), 40)
        .await
        .unwrap();
    let replayed = reopened.replay().await.unwrap();
    assert_eq!(replayed, entries, "reopen must replay all records in order");

    // max_committed restored across sealed + active.
    assert_eq!(reopened.max_committed(), 90);

    // And truncation still works after a reopen: drop everything sealed
    // below 55, the survivors (v >= 60) remain.
    reopened.truncate_below(55).await.unwrap();
    let after = reopened.replay().await.unwrap();
    assert!(
        after.iter().all(|e| e.commit_version > 55),
        "post-reopen truncate must drop drained sealed, got {:?}",
        after.iter().map(|e| e.commit_version).collect::<Vec<_>>()
    );
}

/// F6c growth-limit (wal level): under a small `max_bytes`, an append → seal →
/// `truncate_below(highest_durable)` loop must keep the on-disk `*.wal` file
/// count BOUNDED — the sealed segments below the durable watermark are reclaimed
/// every iteration, so the file count tracks `active + O(1)` and does NOT grow
/// with the iteration count K. Proves truncation actually releases disk under a
/// steady drain, not just in a one-shot.
#[tokio::test]
async fn bounded_segment_count_under_append_truncate_loop() {
    let dir = TempDir::new().unwrap();
    // Tiny cap so each batch seals quickly and many segments would accumulate
    // without truncation.
    let set = SegmentSet::open(dir.path().to_path_buf(), 64)
        .await
        .unwrap();

    const K: u64 = 200;
    let mut max_pre_trunc = 0usize;
    let mut max_post_trunc = 0usize;
    let mut v = 0u64;
    for k in 1..=K {
        // A batch of a few records with strictly increasing commit_version.
        for _ in 0..3 {
            v += 1;
            set.append_batch(vec![entry(v % 250, v).encode().unwrap()], v)
                .await
                .unwrap();
        }

        // Before truncation: the just-sealed segments accumulate — confirms
        // rotation genuinely happened (the cap is exercised).
        let pre = seg_file_count(dir.path());
        if pre > max_pre_trunc {
            max_pre_trunc = pre;
        }

        // Everything committed so far is "durable" → truncate below the top.
        set.truncate_below(v).await.unwrap();

        // DETERMINISTIC core of the bounded invariant (independent of FS
        // directory-cache timing): after truncate_below(v) with v = the
        // highest commit_version appended so far, NO tracked sealed segment
        // is still reclaimable at v — every sealed segment whose
        // max_version <= v was claimed for deletion in this pass. The
        // active segment is never reclaimable by construction (I3), so a
        // `true` here would mean a sealed segment survived truncation it
        // should not have → unbounded disk growth. This assertion does not
        // touch the filesystem, so it cannot flake on NTFS metadata lag.
        assert!(
            !set.has_truncatable(v),
            "at iter {k} (v={v}) a tracked sealed segment is still reclaimable \
             after truncate_below(v) — truncation is leaking sealed segments \
             (unbounded disk-growth vector)"
        );

        let post = seg_file_count(dir.path());
        if post > max_post_trunc {
            max_post_trunc = post;
        }
        // The bound is independent of k: after truncation only the active
        // segment (sealed-but-truncatable below the top are all gone) plus an
        // O(1) remainder survive. Crucially it must NOT grow with K.
        assert!(
            post <= 4,
            "post-truncate segment count must stay bounded under the loop; \
             at iter {k} (v={v}) saw {post} files"
        );
    }

    // The loop genuinely rotated sealed segments (otherwise the bound proves
    // nothing — a single active segment trivially stays bounded).
    assert!(
        max_pre_trunc >= 2,
        "loop must have sealed a segment before truncation (max_pre_trunc={max_pre_trunc})"
    );
    // Truncation reclaimed them: the post-truncate count never grew with K and
    // stayed at the steady-state floor (~active).
    assert!(
        max_post_trunc <= 4,
        "post-truncate count must stay at the steady-state floor regardless of \
         K={K} (max_post_trunc={max_post_trunc})"
    );
}

/// Path of the ACTIVE segment file (highest-seq `NNNNNNNN.wal`) — the append
/// tail, the only file a torn tail can legitimately land in.
fn active_seg_path(dir: &std::path::Path) -> std::path::PathBuf {
    std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let name = e.file_name().to_str()?.to_owned();
            let stem = name.strip_suffix(".wal")?;
            let seq = stem.parse::<u64>().ok()?;
            Some((seq, e.path()))
        })
        .max_by_key(|(seq, _)| *seq)
        .map(|(_, p)| p)
        .expect("at least one .wal segment present")
}

/// D4 — torn tail at the SegmentSet level: in a MULTI-segment set a partial
/// trailing write can only ever land in the ACTIVE segment (the append tail);
/// the sealed segments were fsync'd at seal time (I4), so they are fully written
/// and replay whole. We construct exactly that on-disk state — several sealed
/// segments + an active segment holding valid records — then hand-append a torn
/// frame (len header promises more bytes than follow) to the ACTIVE file, the
/// same shape as `wal_segment_tests::replay_stops_at_torn_tail`. `replay()` must
/// return EVERY sealed record plus EVERY valid active record, discarding only
/// the torn tail, with zero errors. This proves the active-only torn-tail
/// boundary: the rupture in `active` does not truncate or corrupt the sealed
/// prefix.
#[tokio::test]
async fn torn_tail_only_on_active_sealed_intact() {
    torn_tail_only_on_active_sealed_intact_with_tail(&[0xE7, 0x03, 0, 0, b'x', b'x']).await;
}

#[tokio::test]
async fn zero_tail_only_on_active_sealed_intact() {
    for tail_len in [0, 8, 4101] {
        torn_tail_only_on_active_sealed_intact_with_tail(&vec![0; tail_len]).await;
    }
}

async fn torn_tail_only_on_active_sealed_intact_with_tail(tail: &[u8]) {
    let dir = TempDir::new().unwrap();
    // The cap must straddle a single frame (one record does NOT cross it, two
    // do), so records seal in pairs and the LAST record stays in a non-empty
    // active segment — the torn frame then coexists with a genuine valid record
    // in active, the realistic crash shape. Both ends come from the REAL frame
    // size (`[u32 len LE][payload][u32 crc32 LE]` = encoder payload + 8) and the
    // rotate-on boundary `bytes_written >= max_bytes` (same derivation as
    // `truncate_keeps_active_with_sealed_present`).
    let frame_len = entry(0, 0).encode().unwrap().len() as u64 + 8;
    let max_bytes = frame_len * 2 - 1;
    let set = SegmentSet::open(dir.path().to_path_buf(), max_bytes)
        .await
        .unwrap();
    assert!(
        frame_len < max_bytes && frame_len * 2 > max_bytes,
        "test threshold assumption broke: frame={frame_len}, max_bytes={max_bytes}"
    );

    // 7 strictly-versioned records: with that pairing, records 1..=6 seal
    // (3 sealed segments) and record 7 (v=70) lives in the active segment.
    let entries: Vec<WalEntryV2> = (1..=7u64).map(|i| entry(i, i * 10)).collect();
    for e in &entries {
        set.append_batch(vec![e.encode().unwrap()], e.commit_version)
            .await
            .unwrap();
    }
    set.sync().await.unwrap();

    // Confirm we genuinely have a multi-segment set (>= 1 sealed + active) AND
    // that the active segment is non-empty (holds the trailing valid record).
    assert!(
        seg_file_count(dir.path()) >= 2,
        "test needs >= 2 segments (sealed + active) to exercise the boundary"
    );
    let active = active_seg_path(dir.path());
    let active_before = WalSegment::open(active.clone())
        .await
        .unwrap()
        .replay()
        .await
        .unwrap();
    assert_eq!(
        active_before
            .iter()
            .map(|e| e.commit_version)
            .collect::<Vec<_>>(),
        vec![70],
        "the active segment must hold the trailing valid record (v=70) so the \
         torn frame coexists with a real record, not an empty file"
    );

    // Hand-append the requested crash tail to the ACTIVE segment. The sealed
    // segments are left untouched (fully written + fsync'd at seal, I4).
    {
        let mut f = OpenOptions::new().append(true).open(&active).unwrap();
        f.write_all(tail).unwrap();
        f.flush().unwrap();
    }

    // Reopen and replay: the crash tail in active is discarded, but EVERY sealed
    // record AND the valid active record survive. Zero errors.
    let reopened = SegmentSet::open(dir.path().to_path_buf(), max_bytes)
        .await
        .unwrap();
    let replayed = reopened.replay().await.unwrap();
    assert_eq!(
        replayed, entries,
        "sealed segments replay whole (fsync'd at seal, I4); the active torn \
         tail is dropped but its valid record (v=70) survives — no sealed \
         truncation, no error"
    );
    // Explicitly: the LAST sealed record (v=60) AND the trailing active record
    // (v=70) are both present, proving the active rupture did not bleed into the
    // sealed prefix nor swallow the valid active record before it.
    assert!(
        replayed.iter().any(|e| e.commit_version == 60),
        "the last sealed record must survive an active-segment torn tail"
    );
    assert!(
        replayed.iter().any(|e| e.commit_version == 70),
        "the valid active record before the torn frame must survive"
    );
}

/// Group-commit version flow: after `WalGroupCommit::append(payload, v, tier)`
/// the underlying segment's `max_committed()` reflects `v` (the watermark
/// threads end-to-end through the append path).
#[tokio::test]
async fn group_commit_threads_version_to_segment() {
    let dir = TempDir::new().unwrap();
    let segset = SegmentSet::open(dir.path().to_path_buf(), 64 * 1024 * 1024)
        .await
        .unwrap();
    let sink = Arc::new(WalSink::File(segset));
    let gc = WalGroupCommit::new(Arc::clone(&sink));

    gc.append(entry(1, 42).encode().unwrap(), 42, WalDurability::Synced)
        .await
        .unwrap();

    // The leader folded the window's max commit_version into the sink, so the
    // segment's watermark now sees >= 42 — the version threaded end-to-end
    // through append(payload, v, tier) → append_batch(payloads, max_version).
    assert!(
        sink.max_committed() >= 42,
        "segment max_committed must reflect the appended version, got {}",
        sink.max_committed()
    );
}

// ---------------------------------------------------------------------------
// Task #500: sealed-segment max_version sidecar (skip full replay on open).
// ---------------------------------------------------------------------------

/// Path of the sidecar for segment seq `n` in `dir` (`NNNNNNNN.meta`).
fn meta_path(dir: &std::path::Path, n: u64) -> std::path::PathBuf {
    dir.join(format!("{n:08}.meta"))
}

/// Path of segment seq `n` in `dir` (`NNNNNNNN.wal`).
fn wal_path(dir: &std::path::Path, n: u64) -> std::path::PathBuf {
    dir.join(format!("{n:08}.wal"))
}

/// Commit versions of a full replay, in order.
async fn replay_versions(set: &SegmentSet) -> Vec<u64> {
    set.replay()
        .await
        .unwrap()
        .iter()
        .map(|e| e.commit_version)
        .collect()
}

/// Sealing a segment writes a `.meta` sidecar next to its `.wal`, and a reopen
/// picks up the same `max_version` from that sidecar.
#[tokio::test]
async fn seal_writes_sidecar_and_reopen_uses_it() {
    let dir = TempDir::new().unwrap();
    let set = SegmentSet::open(dir.path().to_path_buf(), 32)
        .await
        .unwrap();
    // Two versioned appends force a rotation -> seq 0 gets sealed with a sidecar.
    set.append_batch(vec![entry(1, 11).encode().unwrap()], 11)
        .await
        .unwrap();
    set.append_batch(vec![entry(2, 22).encode().unwrap()], 22)
        .await
        .unwrap();

    assert!(
        meta_path(dir.path(), 0).exists(),
        "sealing seq 0 must write its .meta sidecar"
    );

    let reopened = SegmentSet::open(dir.path().to_path_buf(), 32)
        .await
        .unwrap();
    assert_eq!(reopened.max_committed(), 22);
}

/// PROOF the fast path skips replay: corrupt the sealed segment's DATA (so a
/// full replay would HARD-FAIL as a sealed CRC error) but leave the sidecar
/// intact. If `open` still succeeds with the right `max_version`, it proves it
/// read the sidecar and never replayed the corrupt `.wal`.
#[tokio::test]
async fn valid_sidecar_skips_replay_of_corrupt_data() {
    let dir = TempDir::new().unwrap();
    let set = SegmentSet::open(dir.path().to_path_buf(), 32)
        .await
        .unwrap();
    set.append_batch(vec![entry(1, 11).encode().unwrap()], 11)
        .await
        .unwrap();
    set.append_batch(vec![entry(2, 22).encode().unwrap()], 22)
        .await
        .unwrap();
    drop(set);

    let meta = meta_path(dir.path(), 0);
    assert!(meta.exists(), "precondition: sidecar exists");

    // Corrupt the DATA of the sealed segment (flip a payload byte mid-frame).
    // A `replay_sealed_at_startup` over this would return a hard CRC error.
    {
        let seg = wal_path(dir.path(), 0);
        let mut bytes = std::fs::read(&seg).unwrap();
        assert!(bytes.len() > 6, "segment must have a frame to corrupt");
        bytes[4] ^= 0xFF; // first payload byte (after the 4-byte len header)
        std::fs::write(&seg, &bytes).unwrap();
    }

    let reopened = SegmentSet::open(dir.path().to_path_buf(), 32)
        .await
        .unwrap();
    assert_eq!(
        reopened.max_committed(),
        22,
        "open must use the sidecar's max_version and skip replaying corrupt data"
    );
}

/// Compatibility: an OLD-format segment (no sidecar) opens correctly via the
/// full-replay fallback, yielding the SAME max_version as a sidecar path would.
#[tokio::test]
async fn absent_sidecar_falls_back_to_replay() {
    let dir = TempDir::new().unwrap();
    let set = SegmentSet::open(dir.path().to_path_buf(), 32)
        .await
        .unwrap();
    set.append_batch(vec![entry(1, 11).encode().unwrap()], 11)
        .await
        .unwrap();
    set.append_batch(vec![entry(2, 22).encode().unwrap()], 22)
        .await
        .unwrap();
    drop(set);

    // Simulate a segment sealed by a pre-#500 build: delete the sidecar.
    let meta = meta_path(dir.path(), 0);
    assert!(meta.exists(), "precondition: sidecar exists");
    std::fs::remove_file(&meta).unwrap();

    let reopened = SegmentSet::open(dir.path().to_path_buf(), 32)
        .await
        .unwrap();
    assert_eq!(reopened.max_committed(), 22);
    let replayed = reopened.replay().await.unwrap();
    assert_eq!(
        replayed
            .iter()
            .map(|e| e.commit_version)
            .collect::<Vec<_>>(),
        vec![11, 22]
    );
}

/// A CORRUPTED sidecar (bad CRC) must fall back to replay — NOT be trusted and
/// NOT crash. The intact `.wal` yields the correct max_version.
#[tokio::test]
async fn corrupt_sidecar_falls_back_to_replay() {
    let dir = TempDir::new().unwrap();
    let set = SegmentSet::open(dir.path().to_path_buf(), 32)
        .await
        .unwrap();
    set.append_batch(vec![entry(1, 11).encode().unwrap()], 11)
        .await
        .unwrap();
    set.append_batch(vec![entry(2, 22).encode().unwrap()], 22)
        .await
        .unwrap();
    drop(set);

    // Flip a byte in the sidecar's max_version field WITHOUT fixing the CRC.
    let meta = meta_path(dir.path(), 0);
    let mut bytes = std::fs::read(&meta).unwrap();
    bytes[5] ^= 0xFF;
    std::fs::write(&meta, &bytes).unwrap();

    let reopened = SegmentSet::open(dir.path().to_path_buf(), 32)
        .await
        .unwrap();
    assert_eq!(
        reopened.max_committed(),
        22,
        "a bad-CRC sidecar must be ignored and the .wal replayed"
    );
}

/// A truncated (torn) sidecar must also fall back, not crash.
#[tokio::test]
async fn truncated_sidecar_falls_back_to_replay() {
    let dir = TempDir::new().unwrap();
    let set = SegmentSet::open(dir.path().to_path_buf(), 32)
        .await
        .unwrap();
    set.append_batch(vec![entry(1, 11).encode().unwrap()], 11)
        .await
        .unwrap();
    set.append_batch(vec![entry(2, 22).encode().unwrap()], 22)
        .await
        .unwrap();
    drop(set);

    let meta = meta_path(dir.path(), 0);
    let bytes = std::fs::read(&meta).unwrap();
    std::fs::write(&meta, &bytes[..3]).unwrap();

    let reopened = SegmentSet::open(dir.path().to_path_buf(), 32)
        .await
        .unwrap();
    assert_eq!(reopened.max_committed(), 22);
}

/// Crash-safety: a crash BETWEEN the data fsync and the sidecar write leaves
/// the segment sealed (data durable) with NO sidecar. Open degrades to the
/// replay fallback — no corruption, correct max_version. The on-disk state is
/// byte-identical to a crash right before the sidecar's atomic rename.
#[tokio::test]
async fn crash_between_data_fsync_and_sidecar_degrades_to_replay() {
    let dir = TempDir::new().unwrap();
    let set = SegmentSet::open(dir.path().to_path_buf(), 32)
        .await
        .unwrap();
    for k in 1..=4u64 {
        let v = k * 10;
        set.append_batch(vec![entry(k, v).encode().unwrap()], v)
            .await
            .unwrap();
    }
    set.sync().await.unwrap();
    drop(set);

    // Simulate the crash window for EVERY sealed segment: remove all sidecars,
    // leaving the .wal data fully durable (as it was after its fsync).
    for entry_res in std::fs::read_dir(dir.path()).unwrap() {
        let p = entry_res.unwrap().path();
        if p.extension().and_then(|e| e.to_str()) == Some("meta") {
            std::fs::remove_file(&p).unwrap();
        }
    }

    let reopened = SegmentSet::open(dir.path().to_path_buf(), 32)
        .await
        .unwrap();
    let replayed = reopened.replay().await.unwrap();
    assert_eq!(
        replayed
            .iter()
            .map(|e| e.commit_version)
            .collect::<Vec<_>>(),
        vec![10, 20, 30, 40],
        "no-sidecar crash window must degrade to a correct full replay"
    );
    assert_eq!(reopened.max_committed(), 40);
}

/// Truncation removes the sidecar alongside its `.wal` — no leaked `.meta`.
#[tokio::test]
async fn truncate_removes_sidecar() {
    let dir = TempDir::new().unwrap();
    let set = SegmentSet::open(dir.path().to_path_buf(), 32)
        .await
        .unwrap();
    for k in 1..=4u64 {
        let v = k * 10;
        set.append_batch(vec![entry(k, v).encode().unwrap()], v)
            .await
            .unwrap();
    }
    assert!(meta_path(dir.path(), 0).exists());

    set.truncate_below(u64::MAX).await.unwrap();

    assert!(
        !meta_path(dir.path(), 0).exists(),
        "truncation must remove the sealed segment's sidecar too"
    );
    assert!(
        !wal_path(dir.path(), 0).exists(),
        "truncation must remove the sealed segment's .wal"
    );
}

/// RV-WAL-A025886E — rule: "a segment that has a sidecar never changes."
/// A prior process sealed segment 0 (valid WMT2 sidecar) and crashed before
/// the next segment's file existed. On reopen the highest seq carries a valid
/// WMT2 sidecar, so `open` treats it as SEALED and creates seq+1 — it never
/// goes through repair/reactivation, the sidecar is kept untouched, and all
/// later appends (through v60) land in the new segment.
///
/// Reverts that make this fail on old code: reverting the highest-segment
/// WMT2 check in `SegmentSet::open` re-activates segment 0 (and deletes its
/// sidecar), so the assertions below (sidecar kept, seq1 created, seq0 bytes
/// unchanged, full replay) all fail. The truncation assertions fail with the
/// same revert: re-activated seq 0 is no longer sealed-with-sidecar, so its
/// true max (60, after the append flood) drives `truncate_below(55)`
/// differently and the surviving-version set diverges.
#[tokio::test]
async fn rv_wal_a025886e_valid_wmt2_on_highest_seals_segment() {
    let dir = TempDir::new().unwrap();

    // Build segment 0 with some data, then plant a valid WMT2 sidecar on it,
    // as a prior incarnation would have at seal time.
    {
        let set = SegmentSet::open(dir.path().to_path_buf(), 1 << 20)
            .await
            .unwrap();
        set.append_batch(vec![entry(1, 10).encode().unwrap()], 10)
            .await
            .unwrap();
        set.sync().await.unwrap();
        drop(set);
    }
    crate::segment_meta::write_blocking(&wal_path(dir.path(), 0), 10, false).unwrap();
    let meta_before = std::fs::read(meta_path(dir.path(), 0)).unwrap();
    let wal_before = std::fs::read(wal_path(dir.path(), 0)).unwrap();

    // Reopen: segment 0 must be sealed as-is (sidecar kept), seq 1 created.
    let set = SegmentSet::open(dir.path().to_path_buf(), 32)
        .await
        .unwrap();
    assert_eq!(
        std::fs::read(meta_path(dir.path(), 0)).unwrap(),
        meta_before,
        "a segment with a sidecar never changes: the sidecar must be kept"
    );
    assert_eq!(
        std::fs::read(wal_path(dir.path(), 0)).unwrap(),
        wal_before,
        "a segment with a sidecar never changes: the .wal is never reopened for append/repair"
    );

    // Push well past the stale-looking claim (10) and past `max_bytes` (32):
    // everything must land in seq 1, never back into sealed seq 0.
    for k in 2..=6u64 {
        let v = k * 10; // 20..60
        set.append_batch(vec![entry(k, v).encode().unwrap()], v)
            .await
            .unwrap();
    }
    set.sync().await.unwrap();
    drop(set);

    assert_eq!(
        std::fs::read(wal_path(dir.path(), 0)).unwrap(),
        wal_before,
        "sealed-by-sidecar segment 0 must never receive new appends"
    );
    assert!(
        wal_path(dir.path(), 1).exists(),
        "appends must land in the newly created segment 1"
    );

    // Reopen: replay sees the TRUE data (10..60); truncation keyed on the
    // sidecar value (10) must not delete anything still holding v60.
    let reopened = SegmentSet::open(dir.path().to_path_buf(), 32)
        .await
        .unwrap();
    let replayed = reopened.replay().await.unwrap();
    let versions: Vec<u64> = replayed.iter().map(|e| e.commit_version).collect();
    assert_eq!(versions, vec![10, 20, 30, 40, 50, 60]);

    // (i) The full replay after the appends: v60 landed in seq1, so every
    // version must be visible (already asserted above); re-assert here as the
    // baseline for the truncation step.
    // (ii) truncate_below(55): seq0 (sidecar max 10) may be reclaimed, but
    // seq1 holds v60 and must survive — the sidecar's stale claim (10) must
    // never cause v60's segment to be deleted.
    reopened.truncate_below(55).await.unwrap();
    let after = replay_versions(&reopened).await;
    assert_eq!(
        after,
        vec![60],
        "only v60 (in seq1) survives truncate_below(55); a stale sidecar claim \
         on seq0 must not delete the segment holding v60"
    );
}

/// Task #531 (former #522, found in task #500's second `@fl` review):
/// strengthen the `reactivated_segment_sheds_stale_sidecar` coverage through
/// the OTHER sidecar-shedding call site defensively hardened in task #500 —
/// `SegmentSet::rotate_after_poison`. The existing test exercises the shed in
/// `SegmentSet::open`; its end-to-end tail is NOT load-bearing for THIS path
/// (replay ignores sidecars, and `seal_and_rotate` always rewrites the sidecar
/// correctly). This test drives the poison-rotation disaster path directly.
///
/// Scenario reproduced: a segment that already carries a STALE on-disk
/// max_version sidecar (too-low, from a prior incarnation that sealed it, then
/// re-activated it after a crash) accumulates real data PAST the stale claim,
/// then gets POISONED (a live write/sync failure) and rotated out via
/// `rotate_after_poison`. If that path did NOT shed the stale sidecar, the
/// poisoned-and-sealed segment would keep its too-low `.meta` on disk, and a
/// future `open` would trust it — computing max_version=10 instead of the true
/// 60, so `truncate_below(50)` would delete a segment still holding v=60 data:
/// silent data loss. The `remove_blocking` call in `rotate_after_poison`
/// (added in task #500) prevents exactly this.
///
/// Load-bearing distinctly from the mid-test assertion in the sibling test:
/// here the stale sidecar is planted AFTER `open` (so `open`'s own shed cannot
/// account for it), and it is `rotate_after_poison` — not `open`, not
/// `seal_and_rotate` — that must remove it. Without task #500's fix the final
/// reopen would report max_committed()==10 (the stale claim), not 60.
#[tokio::test]
async fn poison_rotation_sheds_stale_sidecar() {
    let dir = TempDir::new().unwrap();

    // Large cap → no size-based rotation; segment 0 stays active and holds the
    // real data.
    let set = SegmentSet::open(dir.path().to_path_buf(), 1 << 20)
        .await
        .unwrap();

    // Append the TRUE data (commit_version 60) and sync it durable.
    set.append_batch(vec![entry(1, 60).encode().unwrap()], 60)
        .await
        .unwrap();
    set.sync().await.unwrap();

    // Plant a STALE sidecar on the ACTIVE segment (seq 0) claiming max=10 —
    // AFTER open, so `open`'s own re-activation shed cannot be what removes it.
    // Only `rotate_after_poison` (below) can shed it now.
    crate::segment_meta::write_blocking(&wal_path(dir.path(), 0), 10, false).unwrap();
    assert!(
        meta_path(dir.path(), 0).exists(),
        "stale sidecar planted on the active segment"
    );

    // Poison the active segment (simulate a live write/sync failure) so the
    // NEXT append drives the `rotate_after_poison` branch.
    set.active_segment_for_test().mark_poisoned();

    // Trigger the poison rotation: `append_batch` sees the active segment is
    // poisoned, calls `rotate_after_poison` (sealing seq 0, opening seq 1),
    // then writes the new batch to the fresh segment. This is the path under
    // test — segment 0 is sealed-as-poisoned here.
    set.append_batch(vec![entry(2, 70).encode().unwrap()], 70)
        .await
        .unwrap();

    // THE load-bearing assertion for the rotate_after_poison shed: the
    // poisoned-and-sealed segment 0 must NOT keep its stale sidecar. Without
    // task #500's `remove_blocking` in `rotate_after_poison`, `0.meta` (max=10)
    // survives here.
    assert!(
        !meta_path(dir.path(), 0).exists(),
        "rotate_after_poison must shed the poisoned segment's stale sidecar; \
         a surviving too-low sidecar would mislead a future open's truncation"
    );

    set.sync().await.unwrap();
    drop(set);

    // Reopen: segment 0 is sealed. With the fix, no sidecar survived, so `open`
    // replays segment 0 and derives the TRUE max_version (60). Without the fix,
    // `open` would read the stale sidecar and trust max_version=10 — the
    // silent-under-truncation vector.
    //
    // (Reopen restores the active segment 1's retained maximum — 70, the batch
    // appended after the rotation — so the cross-segment max_committed() is
    // 70. The sealed seg-0 signal is the truncate_below(55) check below:
    // seg 0 survives with the fix (true max 60), is deleted without it.)
    let reopened = SegmentSet::open(dir.path().to_path_buf(), 1 << 20)
        .await
        .unwrap();
    assert_eq!(
        reopened.max_committed(),
        70,
        "reopen must restore the active segment's retained maximum (70)"
    );

    // Sharpen the disaster proof: a truncate at the stale watermark (10) must
    // NOT delete segment 0, because its true max_version (60) exceeds 10. If a
    // stale `.meta` had survived, `open` would have recorded seg 0's
    // max_version as 10 and this truncate would delete a segment holding v=60
    // data (silent loss). Truncating below 55 leaves seg 0 (max 60) intact.
    let deleted = reopened.truncate_below(55).await.unwrap();
    assert_eq!(
        deleted, 0,
        "sealed segment 0 (true max 60) must NOT be reclaimable below 55; a \
         surviving stale sidecar (max 10) would have wrongly deleted it"
    );
    let replayed = reopened.replay().await.unwrap();
    let versions: Vec<u64> = replayed.iter().map(|e| e.commit_version).collect();
    assert!(
        versions.contains(&60),
        "the v=60 record in the poisoned-then-sealed segment 0 must survive \
         truncate_below(55), got {versions:?}"
    );
}
