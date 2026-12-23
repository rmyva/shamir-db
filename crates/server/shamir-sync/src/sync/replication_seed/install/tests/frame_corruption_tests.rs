#![cfg(unix)]

//! Two layers of frame-corruption coverage.
//!
//! 1. PREFLIGHT (existing matrix): a row file mutated and honestly re-sealed
//!    (`manifest.mpack` sizes/hashes recomputed, `Complete` rewritten) so the
//!    trusted-digest channel is satisfied and the verifier's frame checks
//!    decide the outcome. `installer::install_inner` verifies first, so these
//!    refusals fire BEFORE `stream::import`.
//! 2. IMPORTER (tests suffixed `_after_verification`): the pristine artifact
//!    passes verification, then the boundary-1 callback in `install_with`
//!    (fired after `SeedImageWriter::begin` and immediately before
//!    `stream::import`, installer.rs:149–152) mutates ONLY the row file. The
//!    manifest is never resealed — it was already accepted — so the refusal
//!    must come from `stream::read_frame` (short read, frame-length gate,
//!    frame decode) or the writer's own key-order/duplicate gate.
//!
//! Both layers prove the destination is never published and every staging
//! attempt remains ineligible. Import failures occur after staging creation
//! and MAY leave an abandoned partial attempt by design (Installing receipt,
//! same manifest ⇒ same receipt as the later trusted seed), so attempt COUNT
//! is never asserted to be zero on the importer path.

use std::cell::Cell;
use std::fs;
use std::path::{Path, PathBuf};

use shamir_db::engine::meta::repo_identity::RepoIdentity;
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig, SeedInstallState, SeedReceipt};
use shamir_db::storage::types::RecordKey;
use shamir_db::ShamirDb;
use shamir_types::codecs::interned::query_value_to_inner;
use tokio::runtime::{Builder, Runtime};

use crate::replication_seed::codec::{decode, digest, encode, FRAME_LIMIT};
use crate::replication_seed::exporter::export_open;
use crate::replication_seed::install::installer::{install, install_with};
use crate::replication_seed::install::staging::{destination, find_complete, open_image};
use crate::replication_seed::{verify, Manifest, SeedError};

// Local copies of the `disk_tests` helpers: those are private there and a
// visibility change of an existing item is out of scope for this lane.
fn runtime() -> Runtime {
    Builder::new_current_thread().enable_all().build().unwrap()
}

// String-keyed record literal (the pre-interning shape `doc!` used to lower to).
fn doc_value(
    name: &str,
    value: impl Into<shamir_db::types::value::QueryValue>,
) -> shamir_db::types::value::QueryValue {
    let mut fields = shamir_db::types::common::new_map();
    fields.insert(name.to_string(), value.into());
    shamir_db::types::value::QueryValue::Map(fields)
}

async fn artifact(root: &Path) -> String {
    let source = ShamirDb::init_memory().await.unwrap();
    source.create_db("app").await.expect("create_db");
    source
        .add_repo("app", RepoConfig::new("main", BoxRepoFactory::in_memory()))
        .await
        .unwrap();
    source
        .add_table("app", "main", "rows", false)
        .await
        .unwrap();
    source
        .add_table("app", "main", "empty", false)
        .await
        .unwrap();
    let repo = source.get_db("app").unwrap().get_repo("main").unwrap();
    let table = repo.get_table("rows").await.unwrap();
    let value = query_value_to_inner(
        &doc_value("name", "seeded"),
        table.interner_for_test().get().await.unwrap(),
    )
    .unwrap();
    for key in [b"opaque".as_slice(), b"second".as_slice()] {
        table
            .mvcc_store_for_test()
            .unwrap()
            .set_versioned_no_wait(RecordKey::from_slice(key), value.to_bytes().unwrap())
            .await
            .unwrap();
    }
    export_open(&source, "app", "main", root, 1024)
        .await
        .unwrap()
}

fn attempts(data: &Path) -> usize {
    // A refusal before staging leaves no data directory: no attempts.
    match fs::read_dir(data) {
        Ok(entries) => entries
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().contains("-attempt-"))
            .count(),
        Err(_) => 0,
    }
}

/// Expected failure mode, asserted by variant (typed), never swallowed.
enum Refusal {
    /// Invalid seed, optionally with this exact diagnostic substring.
    Invalid(Option<&'static str>),
    /// Short read while a frame prefix is cut mid-header.
    Io,
}

/// Expected importer (`stream::import`) failure mode after boundary-1
/// mutation, asserted by exact typed variant.
enum ImportRefusal {
    /// `read_frame` short read: `SeedError::Io`.
    Io,
    /// Frame-length gate inside `read_frame`: `SeedError::Invalid` with the
    /// "invalid seed frame length" diagnostic.
    InvalidFrameLength,
    /// Writer-side key ordering/duplicate gate:
    /// `SeedError::Database(DbError::Codec(_))`.
    WriterCodec,
    /// A frame-content byte flip after verification: either the MessagePack
    /// row translation inside `stream::import` refuses
    /// (`SeedError::Database(DbError::Codec(_))`) or the install's
    /// post-import verification detects the file size/hash drift from the
    /// already-accepted manifest (`SeedError::Invalid`).
    DatabaseCodecOrArtifactMismatch,
}

struct Frame {
    bytes: Vec<u8>,
}

impl Clone for Frame {
    fn clone(&self) -> Self {
        Frame {
            bytes: self.bytes.clone(),
        }
    }
}

fn row_file(root: &Path) -> PathBuf {
    let manifest = manifest(root);
    let paths: Vec<&str> = manifest
        .files
        .iter()
        .filter(|file| file.table.is_some())
        .map(|file| file.path.as_str())
        .collect();
    assert_eq!(paths.len(), 1, "fixture has exactly one row file");
    root.join(paths[0])
}

fn manifest(root: &Path) -> Manifest {
    decode(&fs::read(root.join("manifest.mpack")).unwrap()).unwrap()
}

fn split_frames(path: &Path) -> Vec<Frame> {
    let data = fs::read(path).unwrap();
    let mut frames = Vec::new();
    let mut cursor = 0;
    while cursor < data.len() {
        let prefix = &data[cursor..cursor + 4];
        let len = u32::from_be_bytes(prefix.try_into().unwrap()) as usize;
        frames.push(Frame {
            bytes: data[cursor..cursor + 4 + len].to_vec(),
        });
        cursor += 4 + len;
    }
    assert_eq!(cursor, data.len(), "fixture frames tile the row file");
    frames
}

fn write_frames(path: &Path, frames: &[Frame]) {
    let mut data = Vec::new();
    for frame in frames {
        data.extend_from_slice(&frame.bytes);
    }
    fs::write(path, &data).unwrap();
}

fn truncate_file(path: &Path, cut: usize) {
    let mut data = fs::read(path).unwrap();
    data.truncate(cut);
    fs::write(path, &data).unwrap();
}

/// Recompute every row-file record and the digest side files after mutation.
/// `verify` requires canonical manifest bytes, so re-encode is mandatory.
fn reseal(root: &Path) -> String {
    let mut manifest = manifest(root);
    for file in manifest.files.iter_mut() {
        if file.table.is_some() {
            let data = fs::read(root.join(&file.path)).unwrap();
            file.bytes = data.len() as u64;
            file.sha256 = digest(&data);
        }
    }
    let encoded = encode(&manifest).unwrap();
    fs::write(root.join("manifest.mpack"), &encoded).unwrap();
    fs::write(root.join("Complete"), digest(&encoded).as_bytes()).unwrap();
    digest(&encoded)
}

fn set_rows(root: &Path, rows: u64) {
    let mut manifest = manifest(root);
    for file in manifest.files.iter_mut() {
        if file.table.is_some() {
            file.rows = rows;
        }
    }
    let encoded = encode(&manifest).unwrap();
    fs::write(root.join("manifest.mpack"), &encoded).unwrap();
    fs::write(root.join("Complete"), digest(&encoded).as_bytes()).unwrap();
}

/// Test-only fixture reset: the destination is recreated from scratch so
/// repeated copies into the same path cannot hit `create_dir`'s
/// AlreadyExists panic.
fn copy_tree(src: &Path, dst: &Path) {
    if dst.exists() {
        fs::remove_dir_all(dst).unwrap();
    }
    fs::create_dir(dst).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &dst.join(entry.file_name()));
        } else {
            fs::copy(entry.path(), dst.join(entry.file_name())).unwrap();
        }
    }
}

/// Prefix (big-endian length) region of each frame, as (start, end) offsets
/// into the row file, prefix included in `end`.
fn frame_spans(frames: &[Frame]) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut start = 0;
    for frame in frames {
        spans.push((start, start + frame.bytes.len()));
        start += frame.bytes.len();
    }
    spans
}

/// Expected refusal for a cut at `offset`: on a boundary the row count fails,
/// inside a 4-byte prefix the short read is I/O, inside a payload the
/// verifier's explicit truncation diagnostic fires.
fn classify_cut(offset: usize, spans: &[(usize, usize)]) -> Refusal {
    if offset == 0 {
        return Refusal::Invalid(Some("file row count mismatch"));
    }
    for (start, end) in spans {
        if offset == *start {
            return Refusal::Invalid(Some("file row count mismatch"));
        }
        if offset < *start + 4 {
            return Refusal::Io;
        }
        if offset < *end {
            return Refusal::Invalid(Some("truncated row frame"));
        }
    }
    panic!("cut {offset} is the untouched end of the row file");
}

fn overwrite_prefix(frame: &mut Frame, len: u32) {
    frame.bytes[..4].copy_from_slice(&len.to_be_bytes());
}

fn flip(frame: &mut Frame, offset: usize) {
    frame.bytes[offset] ^= 0x01;
}

/// Run the installer against the corrupted artifact and prove, for every
/// refusal: the destination is absent, no attempt directory exists, and the
/// same corrupted artifact refuses again. Returns once the data dir is proven
/// still clean for a trusted seed.
fn assert_refused(
    rt: &Runtime,
    data: &Path,
    seed: &Path,
    digest: &str,
    expected: Refusal,
    context: &str,
) {
    let target = destination(data, "app", "main");
    assert!(!target.exists(), "{context}: precondition");
    let error = rt
        .block_on(install(data, "app", "main", seed, digest))
        .unwrap_err();
    match (&error, &expected) {
        (SeedError::Invalid(message), Refusal::Invalid(substring)) => {
            if let Some(substring) = substring {
                assert!(
                    message.contains(substring),
                    "{context}: unexpected diagnostic {message:?}"
                );
            }
        }
        (SeedError::Io(_), Refusal::Io) => {}
        _ => panic!("{context}: unexpected error {error:?}"),
    }
    // Stage is not published and no attempt is left behind or eligible.
    assert!(!target.exists(), "{context}: stage published");
    assert_eq!(attempts(data), 0, "{context}: stray attempt");
    match expected {
        Refusal::Invalid(_) => {
            assert!(
                matches!(verify(seed), Err(SeedError::Invalid(_))),
                "{context}: verifier variant"
            );
        }
        Refusal::Io => {
            assert!(verify(seed).is_err(), "{context}: verifier accepted");
        }
    }
    // The refusal is stable: retrying the same artifact refuses again.
    assert!(
        rt.block_on(install(data, "app", "main", seed, digest))
            .is_err(),
        "{context}: retry accepted corruption"
    );
    assert!(
        !target.exists() && attempts(data) == 0,
        "{context}: retry mutated"
    );
}

fn trusted_install_succeeds(rt: &Runtime, data: &Path, good: &Path, digest: &str) {
    let receipt = rt
        .block_on(install(data, "app", "main", good, digest))
        .unwrap();
    assert_eq!(receipt.source_db, "app");
    assert_eq!(receipt.source_repo, "main");
    assert_eq!(receipt.artifact_digest, digest);
    assert!(destination(data, "app", "main").exists());
    assert_eq!(attempts(data), 0);
}

// ---- Importer path (boundary-1 mutation after verification passed) ----

/// The receipt the importer derives from the (untouched) manifest of the
/// mutated artifact — identical to the pristine artifact's receipt because
/// only the row file changed.
fn receipt_for(root: &Path, digest: &str) -> SeedReceipt {
    let manifest = manifest(root);
    SeedReceipt {
        artifact_digest: digest.to_owned(),
        source_db: "app".to_owned(),
        source_repo: "main".to_owned(),
        source_identity: RepoIdentity {
            lineage_id: manifest.lineage_id,
            history_epoch: manifest.history_epoch,
        },
        schema_digest: manifest.schema_sha256,
        source_version: manifest.version,
        local_baseline: 1,
    }
}

/// Every attempt directory under `data` must stay openable but incomplete:
/// `staging::open_image` succeeds, `SeedInstallState::require_complete`
/// errors. Data dir absence is tolerated (nothing was staged).
fn attempts_ineligible(rt: &Runtime, data: &Path, context: &str) {
    let Ok(entries) = fs::read_dir(data) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        if !entry.file_name().to_string_lossy().contains("-attempt-") {
            continue;
        }
        let path = entry.path();
        let image = rt.block_on(open_image(&path, "main")).unwrap();
        let ineligible = rt.block_on(async {
            let info = image.tx_info_store().await.unwrap();
            SeedInstallState::require_complete(&info, true)
                .await
                .is_err()
        });
        assert!(
            ineligible,
            "{context}: attempt {} must stay ineligible",
            path.display()
        );
        drop(image);
    }
}

/// Run one importer corruption case: the pristine artifact verifies, the
/// boundary-1 callback mutates only the row file (no reseal — the manifest
/// was already accepted), and `stream::import` must refuse with the exact
/// typed variant. Then: destination unpublished, no attempt resolvable as
/// complete, all attempts ineligible.
fn run_import_case(
    rt: &Runtime,
    data: &Path,
    corrupt: &Path,
    digest: &str,
    mutate: &dyn Fn(),
    expected: ImportRefusal,
    context: &str,
) {
    let target = destination(data, "app", "main");
    assert!(!target.exists(), "{context}: precondition target absent");
    // The mutation MUST fire inside the boundary-1 callback, i.e. after the
    // installer verifier accepted the pristine on-disk artifact and before
    // `stream::import` reads the row file. The flag proves the callback ran;
    // if `import` failed before boundary 1 this assertion goes red instead of
    // silently passing on a verifier refusal.
    let mutated = Cell::new(false);
    let error = rt
        .block_on(install_with(data, "app", "main", corrupt, digest, |at| {
            if at == 1 {
                mutate();
                mutated.set(true);
            }
            Ok(())
        }))
        .unwrap_err();
    assert!(
        mutated.get(),
        "{context}: boundary-1 callback never ran; verifier refused first"
    );
    match (&error, &expected) {
        (SeedError::Io(_), ImportRefusal::Io) => {}
        (SeedError::Invalid(message), ImportRefusal::InvalidFrameLength) => assert!(
            message.contains("invalid seed frame length")
                || message.contains("trailing MessagePack bytes"),
            "{context}: unexpected diagnostic {message:?}"
        ),
        (SeedError::Database(error), ImportRefusal::WriterCodec) => assert!(
            matches!(error, shamir_db::DbError::Codec(_)),
            "{context}: unexpected database error {error:?}"
        ),
        (SeedError::Database(error), ImportRefusal::DatabaseCodecOrArtifactMismatch) => assert!(
            matches!(error, shamir_db::DbError::Codec(_)),
            "{context}: unexpected database error {error:?}"
        ),
        (SeedError::Invalid(_), ImportRefusal::DatabaseCodecOrArtifactMismatch) => {}
        _ => panic!("{context}: unexpected importer error {error:?}"),
    }
    assert!(!target.exists(), "{context}: stage published");
    let receipt = receipt_for(corrupt, digest);
    let resolved = rt.block_on(find_complete(&target, &receipt)).unwrap();
    assert!(
        resolved.is_none(),
        "{context}: an abandoned attempt resolved as complete"
    );
    attempts_ineligible(rt, data, context);
}

/// After all importer refusals, the trusted seed still installs cleanly into
/// the same data dir (abandoned attempts stay unpublishable) and resolves
/// only via the published destination.
fn trusted_install_after_refusals(rt: &Runtime, data: &Path, good: &Path, digest: &str) {
    let receipt = rt
        .block_on(install(data, "app", "main", good, digest))
        .unwrap();
    let target = destination(data, "app", "main");
    assert!(target.exists(), "trusted seed must publish after refusals");
    assert_eq!(receipt.artifact_digest, digest);
    let resolved = rt.block_on(find_complete(&target, &receipt)).unwrap();
    assert_eq!(resolved.as_deref(), Some(target.as_path()));
    attempts_ineligible(rt, data, "after trusted install");
}

fn setup() -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf, String) {
    let dir = tempfile::tempdir().unwrap();
    let pristine = dir.path().join("pristine");
    let good = dir.path().join("seed-good");
    let corrupt = dir.path().join("seed-corrupt");
    let data = dir.path().join("data");
    let hash = runtime().block_on(artifact(&pristine));
    copy_tree(&pristine, &good);
    (dir, good, corrupt, data, hash)
}

#[test]
fn truncation_at_every_boundary_and_inside_each_frame_is_refused() {
    let (_dir, good, corrupt, data, good_hash) = setup();
    let rt = runtime();
    let pristine = corrupt.parent().unwrap().join("pristine");
    let row = row_file(&pristine);
    let spans = frame_spans(&split_frames(&row));
    let total: usize = spans.last().unwrap().1;
    let mut cuts: Vec<(usize, Refusal)> = Vec::new();
    for offset in 0..total {
        if offset != total {
            cuts.push((offset, classify_cut(offset, &spans)));
        }
    }
    assert!(cuts.len() >= 6, "fixture spans enough cut points");
    for (offset, expected) in cuts {
        copy_tree(&pristine, &corrupt);
        truncate_file(&row_file(&corrupt), offset);
        let digest = reseal(&corrupt);
        assert_refused(
            &rt,
            &data,
            &corrupt,
            &digest,
            expected,
            &format!("cut at {offset}"),
        );
    }
    drop(rt);
    let rt = runtime();
    trusted_install_succeeds(&rt, &data, &good, &good_hash);
}

#[test]
fn inflated_frame_lengths_are_refused_and_stage_is_not_published() {
    let (_dir, good, corrupt, data, good_hash) = setup();
    let rt = runtime();
    let pristine = corrupt.parent().unwrap().join("pristine");
    let row = row_file(&pristine);
    let frames = split_frames(&row);
    let actual = u32::from_be_bytes(frames[0].bytes[..4].try_into().unwrap());
    let limit = u32::try_from(FRAME_LIMIT).unwrap();
    let cases: Vec<(u32, Refusal)> = vec![
        (0, Refusal::Invalid(Some("invalid row frame length"))),
        (limit, Refusal::Invalid(Some("truncated row frame"))),
        (
            limit + 1,
            Refusal::Invalid(Some("invalid row frame length")),
        ),
        (u32::MAX, Refusal::Invalid(Some("invalid row frame length"))),
        // Frame 0 swallows the first prefix byte of frame 1 (the fixture has
        // two or more frames), so the body decodes with one trailing byte.
        (
            actual + 1,
            Refusal::Invalid(Some("trailing MessagePack bytes")),
        ),
    ];
    for (len, expected) in cases {
        copy_tree(&pristine, &corrupt);
        let mut frames = split_frames(&row_file(&corrupt));
        overwrite_prefix(&mut frames[0], len);
        write_frames(&row_file(&corrupt), &frames);
        let digest = reseal(&corrupt);
        assert_refused(
            &rt,
            &data,
            &corrupt,
            &digest,
            expected,
            &format!("inflated prefix {len}"),
        );
    }
    drop(rt);
    let rt = runtime();
    trusted_install_succeeds(&rt, &data, &good, &good_hash);
}

#[test]
fn flipped_bytes_in_prefix_and_frame_regions_are_refused() {
    let (_dir, good, corrupt, data, good_hash) = setup();
    let rt = runtime();
    let pristine = corrupt.parent().unwrap().join("pristine");
    let row = row_file(&pristine);
    let frames = split_frames(&row);
    // Regions: every prefix byte of every frame, then the first two content
    // bytes of every frame (MessagePack markers; deep payload-value flips
    // re-seal into a valid trusted artifact and are integrity-by-digest, not
    // corruption).
    let mut flips: Vec<(usize, usize)> = Vec::new();
    for index in 0..frames.len() {
        // Frame-local offsets: 0..4 is the big-endian prefix, 4.. the
        // MessagePack markers of the key then the payload.
        for byte in 0..6 {
            flips.push((index, byte));
        }
    }
    for (index, byte) in flips {
        copy_tree(&pristine, &corrupt);
        let mut frames = split_frames(&row_file(&corrupt));
        flip(&mut frames[index], byte);
        write_frames(&row_file(&corrupt), &frames);
        let digest = reseal(&corrupt);
        assert_refused(
            &rt,
            &data,
            &corrupt,
            &digest,
            Refusal::Invalid(None),
            &format!("flip frame {index} byte {byte}"),
        );
    }
    drop(rt);
    let rt = runtime();
    trusted_install_succeeds(&rt, &data, &good, &good_hash);
}

#[test]
fn row_count_and_key_ordering_corruption_is_refused() {
    let (_dir, good, corrupt, data, good_hash) = setup();
    let rt = runtime();
    let pristine = corrupt.parent().unwrap().join("pristine");

    // Manifest row count above the actual frames: the importer loops exactly
    // `file.rows` times, the verifier counts and refuses the drift first.
    copy_tree(&pristine, &corrupt);
    let digest = {
        let mut manifest = manifest(&corrupt);
        for file in manifest.files.iter_mut() {
            if file.table.is_some() {
                file.rows += 1;
            }
        }
        let encoded = encode(&manifest).unwrap();
        fs::write(corrupt.join("manifest.mpack"), &encoded).unwrap();
        fs::write(corrupt.join("Complete"), digest(&encoded).as_bytes()).unwrap();
        digest(&encoded)
    };
    assert_refused(
        &rt,
        &data,
        &corrupt,
        &digest,
        Refusal::Invalid(Some("file row count mismatch")),
        "rows inflated",
    );

    // Out-of-order keys.
    copy_tree(&pristine, &corrupt);
    let mut frames = split_frames(&row_file(&corrupt));
    frames.reverse();
    write_frames(&row_file(&corrupt), &frames);
    let digest = reseal(&corrupt);
    assert_refused(
        &rt,
        &data,
        &corrupt,
        &digest,
        Refusal::Invalid(Some("duplicate or unordered key")),
        "reversed frames",
    );

    // Duplicate key: first frame appended with an honest row count.
    copy_tree(&pristine, &corrupt);
    let mut frames = split_frames(&row_file(&corrupt));
    let first = frames[0].bytes.clone();
    frames.push(Frame { bytes: first });
    write_frames(&row_file(&corrupt), &frames);
    set_rows(&corrupt, frames.len() as u64);
    let digest = reseal(&corrupt);
    assert_refused(
        &rt,
        &data,
        &corrupt,
        &digest,
        Refusal::Invalid(Some("duplicate or unordered key")),
        "duplicated frame",
    );
    drop(rt);
    let rt = runtime();
    trusted_install_succeeds(&rt, &data, &good, &good_hash);
}

/// The trusted `good` seed installs into the same data dir every refusal ran
/// against; `find_complete` then resolves only the published destination and
/// no attempt.
#[test]
fn refusals_leave_destination_eligible_only_for_complete_seed() {
    let (_dir, good, corrupt, data, good_hash) = setup();
    copy_tree(&good.parent().unwrap().join("pristine"), &corrupt);
    let mut frames = split_frames(&row_file(&corrupt));
    overwrite_prefix(&mut frames[0], u32::MAX);
    write_frames(&row_file(&corrupt), &frames);
    let corrupt_digest = reseal(&corrupt);
    let rt = runtime();
    let receipt = rt
        .block_on(install(&data, "app", "main", &good, &good_hash))
        .unwrap();
    let target = destination(&data, "app", "main");
    assert!(target.exists());
    assert_eq!(attempts(&data), 0);
    let resolved = rt
        .block_on(find_complete(&target, &receipt))
        .unwrap()
        .expect("published destination eligible");
    assert_eq!(resolved, target);
    assert!(rt
        .block_on(install(&data, "app", "main", &corrupt, &corrupt_digest))
        .is_err());
    drop(rt);
}

/// Every malformed category reaches `stream::import` itself: cuts inside and
/// between frames (`SeedError::Io` from `read_exact`), inflated frame
/// prefixes (length gate / short read) and byte flips. Every mutation is
/// applied INSIDE the boundary-1 callback of `install_with`, i.e. AFTER the
/// installer verifier accepted the pristine artifact and immediately before
/// `stream::import` reads the row file. The manifest is never resealed.
#[test]
fn importer_refuses_cuts_prefixes_and_flips_after_verification() {
    let (_dir, good, corrupt, data, good_hash) = setup();
    let rt = runtime();
    let pristine = corrupt.parent().unwrap().join("pristine");
    let pristine_row = row_file(&pristine);
    let frames = split_frames(&pristine_row);
    let spans = frame_spans(&frames);
    let total = spans.last().unwrap().1;
    assert!(total <= 512, "fixture grew; stride the case sweeps");
    assert!(frames.len() >= 2, "fixture needs at least two row frames");

    // Cuts at EVERY byte offset of the row file (0..total): the artifact
    // starts pristine, verify() accepts it, and the truncation happens only
    // inside the boundary-1 callback. Every truncation short-reads inside
    // `read_frame` (`SeedError::Io`).
    for offset in 0..total {
        copy_tree(&pristine, &corrupt);
        let row = row_file(&corrupt);
        run_import_case(
            &rt,
            &data,
            &corrupt,
            &good_hash,
            &move || truncate_file(&row, offset),
            ImportRefusal::Io,
            &format!("row file cut at offset {offset} of {total}"),
        );
    }

    // Inflated frame-0 prefixes: length gate for 0/over-limit, short read
    // for in-limit lengths larger than the remaining file, trailing-byte
    // refusal when frame 0 swallows one byte of frame 1 (actual + 1).
    let limit = u32::try_from(FRAME_LIMIT).unwrap();
    let actual = u32::from_be_bytes(frames[0].bytes[..4].try_into().unwrap());
    let prefix_cases: [(u32, ImportRefusal, &str); 5] = [
        (0, ImportRefusal::InvalidFrameLength, "zero length"),
        (limit, ImportRefusal::Io, "exact frame limit"),
        (
            limit + 1,
            ImportRefusal::InvalidFrameLength,
            "frame limit + 1",
        ),
        (u32::MAX, ImportRefusal::InvalidFrameLength, "u32::MAX"),
        (
            actual + 1,
            ImportRefusal::InvalidFrameLength,
            "actual length + 1",
        ),
    ];
    for (len, expected, label) in prefix_cases {
        copy_tree(&pristine, &corrupt);
        let row = row_file(&corrupt);
        run_import_case(
            &rt,
            &data,
            &corrupt,
            &good_hash,
            &move || {
                let mut frames = split_frames(&row);
                overwrite_prefix(&mut frames[0], len);
                write_frames(&row, &frames);
            },
            expected,
            &format!("inflated prefix {len} ({label})"),
        );
    }

    // Prefix-byte flips (framing bytes only). Big-endian length bytes:
    // flipping byte 0 or 3 crosses the 16 MiB frame-length gate; flipping
    // byte 1 or 2 inflates the length past the remaining file (fixture is
    // < 512 bytes, asserted above) and short-reads.
    let flip_cases: [(usize, usize, ImportRefusal, &str); 5] = [
        (0, 0, ImportRefusal::InvalidFrameLength, "prefix byte 0"),
        (0, 3, ImportRefusal::InvalidFrameLength, "prefix byte 3"),
        (0, 1, ImportRefusal::Io, "prefix byte 1"),
        (1, 0, ImportRefusal::InvalidFrameLength, "prefix byte 0"),
        (1, 1, ImportRefusal::Io, "prefix byte 1"),
    ];
    for (index, byte, expected, label) in flip_cases {
        copy_tree(&pristine, &corrupt);
        let row = row_file(&corrupt);
        run_import_case(
            &rt,
            &data,
            &corrupt,
            &good_hash,
            &move || {
                let mut frames = split_frames(&row);
                frames[index].bytes[byte] ^= 0x01;
                write_frames(&row, &frames);
            },
            expected,
            &format!("prefix flip frame {index} byte {byte} ({label})"),
        );
    }

    // Frame-CONTENT byte flips (not just the length prefix): the manifest is
    // NEVER resealed here, so the on-disk artifact keeps its original hash.
    // The post-import verification detects these valid-looking frame
    // mutations too — a flipped payload byte still parses as a frame but the
    // artifact no longer matches the manifest hash/size the verifier already
    // accepted, and an invalid mutation fails MessagePack/row translation in
    // `stream::import`. Offsets are frame-local: 4 (first payload byte,
    // right after the 4-byte prefix) and bytes.len()-1 (last payload byte).
    // Both typed outcomes are accepted: Database(Codec(_)) from translation
    // or Invalid from post-import verification; never generic or success.
    let mut content_flip_cases: Vec<(usize, usize)> = Vec::new();
    for (index, frame) in frames.iter().enumerate() {
        content_flip_cases.push((index, 4));
        content_flip_cases.push((index, frame.bytes.len() - 1));
    }
    for (index, byte) in content_flip_cases {
        copy_tree(&pristine, &corrupt);
        let row = row_file(&corrupt);
        let size = frames[index].bytes.len();
        run_import_case(
            &rt,
            &data,
            &corrupt,
            &good_hash,
            &move || {
                let mut frames = split_frames(&row);
                frames[index].bytes[byte] ^= 0x01;
                write_frames(&row, &frames);
            },
            ImportRefusal::DatabaseCodecOrArtifactMismatch,
            &format!("content flip frame {index} byte {byte} of {size}"),
        );
    }

    drop(rt);
    let rt = runtime();
    trusted_install_after_refusals(&rt, &data, &good, &good_hash);
}

/// Row-frame order and duplication: with the manifest untouched the importer
/// replays exactly `file.rows` frames, so reordering/duplicating the frames
/// inside the boundary-1 callback hands the writer out-of-order or duplicate
/// keys — the writer's own gate refuses
/// (`SeedError::Database(DbError::Codec(_))`), with no reseal needed because
/// the manifest was already accepted.
#[test]
fn importer_refuses_row_frame_order_and_duplicate_after_verification() {
    let (_dir, good, corrupt, data, good_hash) = setup();
    let rt = runtime();
    let pristine = corrupt.parent().unwrap().join("pristine");

    // Reversed frame order.
    copy_tree(&pristine, &corrupt);
    let frames = split_frames(&row_file(&corrupt));
    assert!(frames.len() >= 2, "fixture needs at least two row frames");
    let row = row_file(&corrupt);
    run_import_case(
        &rt,
        &data,
        &corrupt,
        &good_hash,
        &move || {
            let mut frames = split_frames(&row);
            frames.reverse();
            write_frames(&row, &frames);
        },
        ImportRefusal::WriterCodec,
        "reversed row frames",
    );

    // Duplicate key: the first frame replayed twice, the second dropped
    // (preserving the manifest row count).
    copy_tree(&pristine, &corrupt);
    let row = row_file(&corrupt);
    run_import_case(
        &rt,
        &data,
        &corrupt,
        &good_hash,
        &move || {
            let mut frames = split_frames(&row);
            let first = frames[0].bytes.clone();
            frames.truncate(1);
            frames.push(Frame { bytes: first });
            write_frames(&row, &frames);
        },
        ImportRefusal::WriterCodec,
        "duplicated first row frame",
    );

    drop(rt);
    let rt = runtime();
    trusted_install_after_refusals(&rt, &data, &good, &good_hash);
}
