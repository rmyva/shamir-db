use std::fs;
use std::path::Path;

use shamir_collections::TMap;
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::storage::types::RecordKey;
use shamir_db::ShamirDb;
use shamir_types::types::value::InnerValue;
use tempfile::TempDir;

use crate::replication_seed::codec::{decode, digest, encode, FRAME_LIMIT};
use crate::replication_seed::exporter::export_open;
use crate::replication_seed::tests::hostile_input::watchdog::{guarded, hex_prefix};
use crate::replication_seed::{verify, Manifest, SeedError};

const REPLACEMENTS: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];

/// Deterministic recursive listing: relative path, directory flag, file bytes.
/// Symlinks are recorded with their target, never followed for reads.
fn snapshot(root: &Path) -> Vec<(String, bool, Vec<u8>)> {
    let mut out = Vec::new();
    walk(root, "", &mut out);
    out.sort_by(|left, right| left.0.cmp(&right.0));
    out
}

fn walk(root: &Path, relative: &str, out: &mut Vec<(String, bool, Vec<u8>)>) {
    for entry in fs::read_dir(root.join(relative)).expect("list root") {
        let entry = entry.expect("entry");
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = if relative.is_empty() {
            name
        } else {
            format!("{relative}/{name}")
        };
        let metadata = fs::symlink_metadata(root.join(&path)).expect("entry metadata");
        if metadata.file_type().is_symlink() {
            let target = fs::read_link(root.join(&path))
                .expect("link target")
                .to_string_lossy()
                .into_owned()
                .into_bytes();
            out.push((path, false, target));
        } else if metadata.is_dir() {
            out.push((path.clone(), true, Vec::new()));
            walk(root, &path, out);
        } else {
            out.push((
                path.clone(),
                false,
                fs::read(root.join(&path)).expect("read"),
            ));
        }
    }
}

fn refuse(result: Result<String, SeedError>, case: &str, bytes: &[u8]) {
    assert!(
        matches!(result, Err(SeedError::Invalid(_))),
        "{case}; input={}",
        hex_prefix(bytes)
    );
}

/// Watched verify with the root-invariance oracle: the mutated tree is
/// snapshotted immediately before verify and compared immediately after the
/// refusal, before any restoration.
fn guarded_verify(root: &Path, case: &str, input: &[u8]) -> Result<String, SeedError> {
    let before = snapshot(root);
    let case_owned = case.to_owned();
    let root_clone = root.to_path_buf();
    let result = guarded(case_owned, input, move || verify(&root_clone));
    assert_eq!(
        snapshot(root),
        before,
        "verifier modified the seed; case={case}"
    );
    result
}

async fn seeded_dir(tag: &str) -> (TempDir, std::path::PathBuf) {
    let db = ShamirDb::init_memory().await.expect("db");
    db.create_db("app").await.expect("create db");
    db.add_repo("app", RepoConfig::new("main", BoxRepoFactory::in_memory()))
        .await
        .expect("repo");
    db.add_table("app", "main", "records", false)
        .await
        .expect("table");
    let repo = db
        .get_db("app")
        .expect("db")
        .get_repo("main")
        .expect("repo");
    let table = repo.get_table("records").await.expect("table");
    let manager = repo.repo_interner().await.expect("interner manager");
    let interner = manager.get().await.expect("interner");
    let field = interner.touch_ind("name").expect("touch").into_key();
    let mut record = TMap::default();
    record.insert(field, InnerValue::Int(7));
    let payload = InnerValue::Map(record)
        .to_bytes()
        .expect("payload bytes")
        .to_vec();
    let mvcc = table.mvcc_store_for_test().expect("mvcc");
    for key in [[1u8, 2, 3], [3u8, 2, 1], [9u8, 9, 9]] {
        mvcc.set_versioned_no_wait(RecordKey::from_slice(&key), payload.clone().into())
            .await
            .expect("row");
    }
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().join(tag);
    export_open(&db, "app", "main", &root, 1024)
        .await
        .expect("export");
    (temp, root)
}

fn manifest_bytes(root: &Path) -> Vec<u8> {
    fs::read(root.join("manifest.mpack")).expect("manifest bytes")
}

fn row_files(root: &Path) -> Vec<(String, Vec<u8>)> {
    let manifest: Manifest = decode(&manifest_bytes(root)).expect("manifest decode");
    manifest
        .files
        .iter()
        .filter(|file| file.table.is_some())
        .map(|file| {
            (
                file.path.clone(),
                fs::read(root.join(&file.path)).expect("row bytes"),
            )
        })
        .collect()
}

/// Republish manifest and Complete through the crate's own encoder/digest
/// writer path so verify reaches row-frame parsing after row-byte changes.
fn republish(root: &Path, row_relative: &str, row: &[u8]) {
    let mut manifest: Manifest = decode(&manifest_bytes(root)).expect("manifest decode");
    let mut updated = false;
    for file in &mut manifest.files {
        if file.path == row_relative {
            file.bytes = row.len() as u64;
            file.sha256 = digest(row);
            updated = true;
        }
    }
    assert!(updated, "row file present in manifest");
    let encoded = encode(&manifest).expect("manifest encode");
    fs::write(root.join("manifest.mpack"), &encoded).expect("write manifest");
    fs::write(root.join("Complete"), digest(&encoded).as_bytes()).expect("write Complete");
}

/// Every proper prefix (including empty) and every non-identical single-byte
/// replacement must be a typed refusal; the tree is proven unchanged around
/// each verify call.
fn byte_mutations_refuse(root: &Path, label: &str, path: &Path, original: &[u8]) {
    for end in 0..original.len() {
        fs::write(path, &original[..end]).expect("write prefix");
        let damaged = fs::read(path).expect("read prefix");
        let case = format!("{label}-prefix-{end}");
        let result = guarded_verify(root, &case, &damaged);
        refuse(
            Err(result.expect_err("proper prefix refused")),
            &case,
            &damaged,
        );
    }
    for (offset, byte) in original.iter().copied().enumerate() {
        for replacement in REPLACEMENTS {
            if byte == replacement {
                continue;
            }
            let mut damaged = original.to_vec();
            damaged[offset] = replacement;
            fs::write(path, &damaged).expect("write replacement");
            let case = format!("{label}-offset-{offset}-byte-{replacement:02x}");
            let result = guarded_verify(root, &case, &damaged);
            refuse(
                Err(result.expect_err("every changed byte refused")),
                &case,
                &damaged,
            );
        }
    }
    fs::write(path, original).expect("restore original bytes");
}

#[tokio::test]
async fn exported_seed_manifest_mutations_never_verify() {
    let (_temp, root) = seeded_dir("manifest-hostile").await;
    let accepted = verify(&root).expect("accepted seed");
    let listing = snapshot(&root);
    let original = manifest_bytes(&root);
    byte_mutations_refuse(&root, "manifest", &root.join("manifest.mpack"), &original);
    assert_eq!(verify(&root).expect("restored control"), accepted);
    assert_eq!(snapshot(&root), listing, "verifier modified the seed");
}

#[tokio::test]
async fn every_exported_row_file_mutations_never_verify() {
    let (_temp, root) = seeded_dir("row-hostile").await;
    let accepted = verify(&root).expect("accepted seed");
    let listing = snapshot(&root);
    let rows = row_files(&root);
    assert!(!rows.is_empty(), "exporter produced row artifacts");
    for (index, (relative, original)) in rows.iter().enumerate() {
        let path = root.join(relative);
        byte_mutations_refuse(&root, &format!("row{index}"), &path, original);
        assert_eq!(verify(&root).expect("restored control"), accepted);
    }
    assert_eq!(snapshot(&root), listing, "verifier modified the seed");
}

#[tokio::test]
async fn rewritten_row_frame_headers_reach_frame_parsing() {
    let (_temp, root) = seeded_dir("row-frame-hostile").await;
    let accepted = verify(&root).expect("accepted seed");
    let listing = snapshot(&root);
    let rows = row_files(&root);
    let (relative, original) = rows.first().expect("row artifact").clone();
    let original_manifest = manifest_bytes(&root);
    let path = root.join(&relative);
    // Real 4-byte big-endian row frame length header (verifier.rs:187-189),
    // parsed from the producer's row artifact, never scanned. The file holds
    // multiple frames, so the first header is not the whole file: derive the
    // header width and the bytes available after it from the artifact itself.
    let header_width = std::mem::size_of::<u32>();
    let parsed_len = u32::from_be_bytes([original[0], original[1], original[2], original[3]]);
    assert!(parsed_len > 0 && (parsed_len as u64) < FRAME_LIMIT as u64);
    assert!(
        original.len() > header_width,
        "row artifact carries a header"
    );
    let after_header = original
        .len()
        .checked_sub(header_width)
        .expect("bytes after first frame header");
    // Strictly above everything after the first header, so the verifier's
    // remaining-bytes check (verifier.rs:197-199) sees a truncated frame.
    let one_beyond = u64::try_from(after_header)
        .expect("bytes after header fit u64")
        .checked_add(1)
        .expect("one-beyond value");
    assert!(
        one_beyond <= u32::MAX as u64,
        "one-beyond fits the u32 header"
    );
    for (kind, value, needle) in [
        ("zero", 0u64, "invalid row frame length"),
        (
            "frame-limit-plus",
            FRAME_LIMIT as u64 + 1,
            "invalid row frame length",
        ),
        (
            "one-beyond",
            one_beyond as u32 as u64,
            "truncated row frame",
        ),
        ("u32max", u32::MAX as u64, "invalid row frame length"),
    ] {
        let mut damaged = original.clone();
        damaged[0..4].copy_from_slice(&(value as u32).to_be_bytes());
        fs::write(&path, &damaged).expect("write rewritten header");
        republish(&root, &relative, &damaged);
        let case = format!("row-frame-header-{kind}");
        let result = guarded_verify(&root, &case, &damaged);
        let error = result.expect_err("rewritten frame length refused");
        assert!(
            error.to_string().contains(needle),
            "{case}; expected '{needle}'; input={}",
            hex_prefix(&damaged)
        );
        refuse(Err(error), &case, &damaged);
        fs::write(&path, &original).expect("restore row file");
        fs::write(root.join("manifest.mpack"), &original_manifest).expect("restore manifest");
        fs::write(root.join("Complete"), digest(&original_manifest).as_bytes())
            .expect("restore Complete");
    }
    assert_eq!(verify(&root).expect("restored control"), accepted);
    assert_eq!(snapshot(&root), listing, "verifier modified the seed");
}

#[tokio::test]
async fn missing_manifest_is_an_io_refusal() {
    let (_temp, root) = seeded_dir("missing-manifest").await;
    let listing = snapshot(&root);
    fs::remove_file(root.join("manifest.mpack")).expect("remove manifest");
    let result = guarded_verify(&root, "missing-manifest", &[]);
    assert!(
        matches!(result, Err(SeedError::Io(_))),
        "missing manifest must be the typed I/O class"
    );
    let original = listing
        .iter()
        .find(|(name, _kind, _bytes)| name == "manifest.mpack")
        .expect("saved manifest")
        .2
        .clone();
    fs::write(root.join("manifest.mpack"), &original).expect("restore manifest");
    assert!(verify(&root).is_ok());
    assert_eq!(snapshot(&root), listing, "verifier modified the seed");
}

#[cfg(unix)]
#[tokio::test]
async fn symlink_outside_root_is_refused_without_outside_reads() {
    let (_temp, root) = seeded_dir("symlink-hostile").await;
    let outside = _temp.path().join("outside-secret");
    let accepted_listing = snapshot(&root);
    let link = root.join("extra-link");
    std::os::unix::fs::symlink(&outside, &link).expect("create dangling symlink");
    let result = guarded_verify(&root, "symlink-outside-root", &[]);
    let error = result.expect_err("symlink entry refused");
    assert!(
        matches!(&error, SeedError::Invalid(message) if message.contains("symlink refused")),
        "symlink refused class"
    );
    // The target never existed: reaching it would have been an outside read.
    assert!(
        !outside.exists(),
        "dangling symlink target must not be materialized"
    );
    fs::remove_file(&link).expect("remove link");
    let linked_root = _temp.path().join("linked-root");
    std::os::unix::fs::symlink(&root, &linked_root).expect("link the root");
    let case = "symlinked-root".to_owned();
    let linked = linked_root.clone();
    let result = guarded(case, &[], move || verify(&linked));
    assert!(
        matches!(result, Err(SeedError::Invalid(_))),
        "symlinked root refused"
    );
    fs::remove_file(&linked_root).expect("remove root link");
    assert_eq!(snapshot(&root), accepted_listing, "root unchanged");
}

#[tokio::test]
async fn verifier_rejects_empty_extra_and_deep_directories() {
    let db = ShamirDb::init_memory().await.expect("db");
    db.create_db("app").await.expect("create db");
    db.add_repo("app", RepoConfig::new("main", BoxRepoFactory::in_memory()))
        .await
        .expect("repo");
    db.add_table("app", "main", "records", false)
        .await
        .expect("table");
    // An export refuses a repository nobody wrote to.
    let repo = db
        .get_db("app")
        .expect("db")
        .get_repo("main")
        .expect("repo");
    let gate = repo.tx_gate().await.expect("tx gate");
    gate.abort_unwritten(gate.assign_next_version());
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().join("seed");
    fs::create_dir(&root).expect("empty seed dir");
    let result = guarded_verify(&root, "empty-directory", &[]);
    assert!(
        matches!(result, Err(SeedError::Io(_))),
        "empty directory is a typed I/O refusal"
    );
    // Export to a fresh, nonexistent child path: the exporter correctly
    // rejects an already-existing output directory such as the empty root.
    let root = temp.path().join("exported-seed");
    export_open(&db, "app", "main", &root, 1024)
        .await
        .expect("export");
    let before = snapshot(&root);
    fs::write(root.join("extra-artifact"), b"extra").expect("extra file");
    let result = guarded_verify(&root, "extra-file", b"extra");
    refuse(
        Err(result.expect_err("extra file refused")),
        "extra-file",
        b"extra",
    );
    fs::remove_file(root.join("extra-artifact")).expect("remove extra");
    fs::create_dir_all(root.join("a/b/c")).expect("deep tree");
    let result = guarded_verify(&root, "directory-depth-3", &[]);
    refuse(
        Err(result.expect_err("directory depth above 2 refused")),
        "directory-depth-3",
        &[],
    );
    fs::remove_dir_all(root.join("a")).expect("remove deep tree");
    assert_eq!(snapshot(&root), before, "root changed after refusals");
}
