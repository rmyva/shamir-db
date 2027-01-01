//! Online-copy restore tests over the real engine facade, the real
//! `EngineBackupPort` capture/seal and the real production `restore`
//! (R2a step 3b-2).
//!
//! Proven, one test per acceptance row:
//! * happy path — the copy (store staged BEFORE a between-copy commit,
//!   WAL staged at the seal point) replays to `V*` on a FRESH target
//!   (clean-machine case) and boots: the probe set equals the sealed
//!   source oracle captured by the fixture (`Snapshot::sealed_rows`) and
//!   the post-seal source-only write is absent;
//! * created-after-capture — a repo registered after the catalogue
//!   capture is reported in `RestoreReport::excluded_repositories` and is
//!   NOT registered on the restored boot;
//! * `EntryAboveVStar` — a manifest recording one-below the captured WAL's
//!   highest entry (files untouched, verifier still accepts) is refused
//!   with the typed replay error naming the repo; the PRE-EXISTING target
//!   content is left byte-identical (read-only online target path, run
//!   with `force = false` and a PANICKING legacy probe — proof the online
//!   path bypasses the caller probe) with no staged/rollback sibling;
//! * `MissingTableRoute` — omitting the committed `rows` route from the
//!   snapshot's system catalogue (public `SystemStore::remove_table`,
//!   keeping the `extra` table) is refused as an unresolved table token
//!   under the same pre-populated-target/panic-probe contract;
//! * missing captured repository directory — ONLY the store directory
//!   removed (WAL and its manifest listing kept), manifest re-hashed,
//!   refused by the consistency check (typed
//!   `RestoreError::Consistency { repo, reason }`) on a fresh target;
//! * captured orphan — ONLY the repo row removed from the snapshot's
//!   catalogue (`SystemStore::remove_repository`, table rows retained):
//!   restore SUCCEEDS on a fresh target with the orphan tolerated (its
//!   store/WAL files stay inert, the boot registers nothing);
//! * captured orphan, strict WAL — the same orphan with the manifest
//!   point decremented (verifier still accepts) is refused with typed
//!   `EntryAboveVStar` naming the repo on a fresh target: the orphan's
//!   WAL still replays strictly;
//! * store contents ABOVE `V*` — the staged store replaced with a fresh
//!   copy of the live store AFTER the post-seal write (WAL and recorded
//!   point untouched): strict replay REFUSES, fail-closed, with the typed
//!   `ReplayToError::Recovery(DbError::Validation(...))` carrying the
//!   exact expected-version mismatch (checked BEFORE any WAL entry is
//!   applied), the fresh target stays absent and no stage/rollback
//!   sibling is left behind.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use shamir_db::engine::db_instance::replay_to::{ReplayScopeError, ReplayToError};
use shamir_db::{DbError, ShamirDb, SystemStoreConfig};
use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_query_builder::Query;
use shamir_query_types::read::{FieldId, OpSlot, QueryRecord, ScopeTable};
use shamir_query_types::write::DVal;
use shamir_test_diag::FlakeGuard;

use super::fixture::{on_big_stack, Fixture};
use crate::backup_online::registry::production_seal_cap;
use crate::backup_online::{EngineBackupPort, PortRunState};
use crate::sync::durability::backup::online::copy_engine::CopyOptions;
use crate::sync::durability::backup::online::manifest;
use crate::sync::durability::backup::online::progress::{BackupProgress, CancelFlag};
use crate::sync::durability::backup::online::protocol::run_online_backup;
use crate::sync::durability::backup::{
    restore_with_probe, verify_manifest, RestoreError, RestoreReport,
};

const SYSTEM_DIR: &str = "shamir_db_meta.redb";

/// Deterministic pre-existing target content for the replay-refusal
/// tests: nested marker files under the restore target `data` dir, so the
/// read-only online refusal path is exercised against a NON-empty target.
const SEED_MARKERS: &[&str] = &["repos/nested/marker.dat", "stamp.preexisting"];

/// Run the synchronous production restore on the (roomy) test thread: the
/// production restore owns its internal deep stacks, so no detached test
/// thread is needed. Online restores bypass the caller probe entirely
/// (read-only target path), so the probe PANICS — if the legacy path ever
/// ran, the test would fail loudly; `force = false` keeps the real gate.
fn run_restore(fixture: &Fixture) -> Result<RestoreReport, RestoreError> {
    let from = fixture.dest_root.join("online");
    let target = fixture.target_data_dir();
    restore_with_probe(&from, &target, false, |_path| {
        panic!("legacy liveness probe must not run for an online snapshot");
    })
}

/// Resolver + wire scope fence for the restored `app/main` (field `name`),
/// built through the public write-admission path; the probe read lowers
/// through this dictionary and carries this live incarnation.
async fn restored_probe_scope(db: &ShamirDb) -> (Rc<dyn FieldResolver>, ScopeTable) {
    let instance = db
        .get_db("app")
        .expect("restored app database")
        .get_repo("main")
        .expect("restored repo");
    let permit = instance
        .write_domain()
        .admit()
        .await
        .expect("write admission");
    let fence = instance
        .dictionary_incarnation_admitted(&permit)
        .await
        .expect("dictionary fence");
    let manager = instance.repo_interner().await.expect("repo interner");
    let interner = manager.get().await.expect("interner");
    let key = interner
        .touch_ind("name")
        .expect("interner touch")
        .into_key();
    let id = FieldId::new(key.id()).expect("interner issued a zero id");
    let mut dict = LocalFieldDictionary::new();
    dict.touch("name", id).expect("dictionary touch");
    (
        Rc::new(dict),
        ScopeTable {
            repo: "main".to_string(),
            incarnation: fence.incarnation.to_vec(),
        },
    )
}

/// Boot the restored `data` directory the way the next boot performs (the
/// same init the fixture used) and return the sorted probe set.
fn boot_probe_rows(fixture: &Fixture) -> Vec<String> {
    let target = fixture.target_data_dir();
    let db = fixture
        .runtime
        .block_on(super::fixture::bounded(
            "boot restored data dir",
            ShamirDb::init(SystemStoreConfig::Fjall(target.join(SYSTEM_DIR))),
        ))
        .expect("boot restored engine");
    fixture
        .runtime
        .block_on(super::fixture::bounded("restored probe read", async {
            let (resolver, scope) = restored_probe_scope(&db).await;
            let query = Query::with_repo("main", "rows").with_scope(Rc::clone(&resolver));
            let mut batch = Batch::new();
            batch.scopes([scope]);
            batch
                .try_query("probe", query)
                .expect("probe query registers");
            let response = db
                .execute("app", &batch.build())
                .await
                .expect("restored probe batch");
            let name_id = resolver.field("name").expect("name field resolves");
            let mut names: Vec<String> = response.results[&OpSlot(0)]
                .records
                .iter()
                .map(|row| match row {
                    QueryRecord::Full(DVal::Map(fields), _) => match fields.get(&name_id) {
                        Some(DVal::String(name)) => name.clone(),
                        other => panic!("restored row lacks the name field: {other:?}"),
                    },
                    other => panic!("expected an id-keyed numeric row record, got: {other:?}"),
                })
                .collect();
            names.sort_unstable();
            names
        }))
}

/// The registered repos of `app` on the restored boot (sorted).
fn boot_repo_names(fixture: &Fixture) -> Vec<String> {
    let target = fixture.target_data_dir();
    let db = fixture
        .runtime
        .block_on(super::fixture::bounded(
            "boot restored data dir",
            ShamirDb::init(SystemStoreConfig::Fjall(target.join(SYSTEM_DIR))),
        ))
        .expect("boot restored engine");
    let mut names = db
        .get_db("app")
        .expect("restored app database")
        .list_repos();
    names.sort();
    names
}

/// Deterministic bytes for one seeded marker file.
fn marker_bytes(rel: &str) -> Vec<u8> {
    format!("pre-existing target marker: {rel}\n").into_bytes()
}

/// Full relative-path -> bytes map of the target `data` directory.
fn target_byte_map(root: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut map = BTreeMap::new();
    collect_target_files(root, root, &mut map);
    map
}

fn collect_target_files(root: &Path, dir: &Path, map: &mut BTreeMap<String, Vec<u8>>) {
    for entry in fs::read_dir(dir).expect("walk target dir") {
        let entry = entry.expect("target dir entry");
        let path = entry.path();
        if path.is_dir() {
            collect_target_files(root, &path, map);
            continue;
        }
        let rel = path
            .strip_prefix(root)
            .expect("relative target path")
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        map.insert(rel, fs::read(&path).expect("read target file"));
    }
}

/// Pre-populate the restore target `data` directory with the deterministic
/// nested markers and return the full byte map for the untouched check.
fn seed_existing_target(fixture: &Fixture) -> BTreeMap<String, Vec<u8>> {
    let data = fixture.target_data_dir();
    for rel in SEED_MARKERS {
        let path = data.join(rel);
        fs::create_dir_all(path.parent().expect("seed parent")).expect("seed parent dir");
        fs::write(&path, marker_bytes(rel)).expect("seed marker file");
    }
    target_byte_map(&data)
}

/// A refused online restore must leave the PRE-EXISTING target content
/// byte-identical and must not leave a staged `*.restore_tmp_*` or a
/// rollback `.pre_restore_backup_*` sibling next to the target.
fn assert_existing_target_untouched(fixture: &Fixture, before: &BTreeMap<String, Vec<u8>>) {
    let data = fixture.target_data_dir();
    let after = target_byte_map(&data);
    assert_eq!(
        after, *before,
        "the online refusal path must not touch the existing target `data` dir"
    );
    assert_no_stage_or_rollback_sibling(fixture);
}

/// A refused online restore on a fresh target must leave the target absent
/// and must not leave a staged or rollback sibling behind.
fn assert_clean_refusal(fixture: &Fixture) {
    assert!(
        !fixture.target_data_dir().exists(),
        "the live target tree must be untouched by a refused restore"
    );
    assert_no_stage_or_rollback_sibling(fixture);
}

fn assert_no_stage_or_rollback_sibling(fixture: &Fixture) {
    let staged: Vec<PathBuf> = fs::read_dir(&fixture.target_root)
        .expect("target root")
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            let name = path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            name.contains("restore_tmp") || name.contains("pre_restore_backup")
        })
        .collect();
    assert!(
        staged.is_empty(),
        "a refused restore must leave no staged/rollback sibling: {staged:?}"
    );
}

/// Happy path on a FRESH target (clean-machine case): the sealed copy
/// replays to `V*` and boots to the sealed source state (asserted against
/// the fixture's sealed oracle AND the expected vector); the post-seal
/// source-only write is absent from the restore.
#[test]
fn restored_online_copy_matches_source_at_seal_on_fresh_target() {
    on_big_stack(|| {
        let fixture = Fixture::new();
        let snapshot = fixture.capture_snapshot(false);
        assert_eq!(
            fixture.probe_rows(),
            ["after_seal", "before_capture", "before_seal"],
            "source oracle: post-seal write is live only"
        );
        snapshot.assert_verifies();

        let report = run_restore(&fixture).expect("online restore must succeed");
        assert!(
            report.files_restored > 0,
            "the restore must copy the snapshot files"
        );
        assert_eq!(
            report.pre_restore_backup, None,
            "a fresh target has no pre-restore backup"
        );
        assert!(
            report.excluded_repositories.is_empty(),
            "no repo was created after capture: {:?}",
            report.excluded_repositories
        );

        let boot = boot_probe_rows(&fixture);
        assert_eq!(
            boot, snapshot.sealed_rows,
            "the restored boot must equal the fixture's sealed probe oracle"
        );
        assert_eq!(
            boot,
            ["before_capture", "before_seal"],
            "the restore must land at the seal point; `after_seal` is source-only"
        );

        drop(fixture);
    })
    .expect("test thread");
}

/// A repo registered after the catalogue capture is copied (its files and
/// catalogue row are in the snapshot) but is excluded from the captured
/// set: reported in the restore and NOT registered on the restored boot.
#[test]
fn repo_created_after_capture_is_excluded_and_not_registered_on_boot() {
    on_big_stack(|| {
        let fixture = Fixture::new();
        let snapshot = fixture.capture_snapshot(true);
        snapshot.assert_verifies();

        let report = run_restore(&fixture).expect("online restore must succeed");
        assert!(
            report
                .excluded_repositories
                .iter()
                .any(|entry| entry.starts_with("app/late")),
            "the late repo must be named in excluded_repositories: {:?}",
            report.excluded_repositories
        );

        let repos = boot_repo_names(&fixture);
        assert!(
            repos.contains(&"main".to_string()),
            "the captured repo must be registered: {repos:?}"
        );
        assert!(
            !repos.contains(&"late".to_string()),
            "the created-after-capture repo must NOT be registered on boot: {repos:?}"
        );

        drop(fixture);
    })
    .expect("test thread");
}

/// The manifest records one BELOW the captured WAL's highest entry (files
/// untouched, verifier still accepts): replay refuses with the typed
/// `EntryAboveVStar` error naming the repo; the pre-populated target stays
/// byte-identical with no staged/rollback sibling.
#[test]
fn wal_entry_above_recorded_point_refuses_replay_naming_the_repo() {
    on_big_stack(|| {
        let fixture = Fixture::new();
        let snapshot = fixture.capture_snapshot(false);
        let _recorded_point = snapshot.decrement_captured_point();
        snapshot.assert_verifies();
        let seeded = seed_existing_target(&fixture);

        match run_restore(&fixture) {
            Ok(report) => {
                panic!("replay of an entry above the recorded point must refuse: {report:?}")
            }
            Err(RestoreError::Replay { repo, source }) => {
                assert_eq!(repo, "app/main", "the refusal must name the repository");
                assert!(
                    matches!(*source, ReplayToError::EntryAboveVStar { .. }),
                    "expected EntryAboveVStar, got: {source}"
                );
            }
            Err(other) => panic!("expected RestoreError::Replay, got: {other}"),
        }
        assert_existing_target_untouched(&fixture, &seeded);

        drop(fixture);
    })
    .expect("test thread");
}

/// The committed `rows` table route is omitted from the snapshot's system
/// catalogue (public `SystemStore::remove_table`; the kept `extra` table
/// prevents `EmptyTableScope`): replay refuses with the typed unresolved
/// token error; the pre-populated target stays byte-identical with no
/// staged/rollback sibling.
#[test]
fn unresolved_table_token_refuses_replay_as_missing_table_route() {
    on_big_stack(|| {
        let fixture = Fixture::new();
        let snapshot = fixture.capture_snapshot(false);
        snapshot.remove_probe_table_route(&fixture);
        snapshot.assert_verifies();
        let seeded = seed_existing_target(&fixture);

        match run_restore(&fixture) {
            Ok(report) => panic!("replay without a table route must refuse: {report:?}"),
            Err(RestoreError::Replay { repo, source }) => {
                assert_eq!(repo, "app/main", "the refusal must name the repository");
                assert!(
                    matches!(
                        *source,
                        ReplayToError::Scope(ReplayScopeError::MissingTableRoute { .. })
                    ),
                    "expected MissingTableRoute, got: {source}"
                );
            }
            Err(other) => panic!("expected RestoreError::Replay, got: {other}"),
        }
        assert_existing_target_untouched(&fixture, &seeded);

        drop(fixture);
    })
    .expect("test thread");
}

/// The captured repository's catalogue row is missing from the snapshot
/// (ONLY the row removed via the public `SystemStore::remove_repository`
/// — the repo row deletion that retains the table rows; the store/WAL
/// directories and the manifest's WAL route stay, manifest re-hashed so
/// verification passes): restore SUCCEEDS on a fresh target — the orphan
/// is tolerated, NOT registered on the restored boot, its staged files
/// stay in place as inert data, and the reported exclusions stay empty
/// (nothing was in the staged catalogue to exclude).
#[test]
fn captured_repo_without_catalogue_row_is_tolerated_inert_orphan() {
    on_big_stack(|| {
        let fixture = Fixture::new();
        let snapshot = fixture.capture_snapshot(false);
        snapshot.drop_captured_repo_row(&fixture);
        snapshot.assert_verifies();

        let report = run_restore(&fixture).expect("a captured orphan must be tolerated");
        assert!(
            report.excluded_repositories.is_empty(),
            "the orphan's row was already gone from the staged catalogue, so \
             nothing was excluded during restore: {:?}",
            report.excluded_repositories
        );
        assert_eq!(
            report.pre_restore_backup, None,
            "a fresh target has no pre-restore backup"
        );

        // The orphan's store/WAL directories are copied into the target as
        // inert data (their files exist), but the restored boot has no
        // repository row for them: `app` opens with zero repos.
        let target = fixture.target_data_dir();
        assert!(
            target.join("repos/main").is_dir(),
            "the orphan store directory must be present in the restored tree"
        );
        assert!(
            target.join("repos/main.shamirwal").is_dir(),
            "the orphan WAL directory must be present in the restored tree"
        );
        let repos = boot_repo_names(&fixture);
        assert!(
            !repos.contains(&"main".to_string()),
            "the orphan must NOT be registered on the restored boot: {repos:?}"
        );

        drop(fixture);
    })
    .expect("test thread");
}

/// Companion negative: the SAME orphan snapshot with the manifest point
/// decremented below the staged WAL's highest entry (verifier still
/// accepts). The orphan still gets a replay job (nothing is silently
/// skipped), so its WAL is checked STRICTLY: replay refuses with the
/// typed `EntryAboveVStar` error naming the repo even though the repo has
/// no catalogue row, and the fresh target stays absent with staging
/// cleaned.
#[test]
fn captured_orphan_wal_is_replayed_strictly_on_tampered_point() {
    on_big_stack(|| {
        let guard = FlakeGuard::new("captured_orphan_wal_is_replayed_strictly_on_tampered_point");
        let fixture = Fixture::new();
        guard.mark("fixture-created");
        guard.note("hash scope", "online snapshot tree");
        guard.note("lock scope", "isolated inspection SystemStore copy");
        let snapshot = fixture.capture_snapshot(false);
        guard.mark("snapshot-captured-and-hashed");
        snapshot.drop_captured_repo_row(&fixture);
        guard.mark("snapshot-system-store-edited-and-rehashed");
        let _recorded_point = snapshot.decrement_captured_point();
        guard.mark("manifest-point-decremented");
        snapshot.assert_verifies();
        guard.mark("tampered-snapshot-verifies");

        match run_restore(&fixture) {
            Ok(report) => {
                panic!("an orphan replayed past its recorded point must refuse: {report:?}")
            }
            Err(RestoreError::Replay { repo, source }) => {
                assert_eq!(repo, "app/main", "the refusal must name the repository");
                assert!(
                    matches!(*source, ReplayToError::EntryAboveVStar { .. }),
                    "expected EntryAboveVStar, got: {source}"
                );
            }
            Err(other) => panic!("expected RestoreError::Replay, got: {other}"),
        }
        guard.mark("restore-refused-at-expected-wal-point");
        assert_clean_refusal(&fixture);
        guard.mark("refusal-cleanup-verified");

        drop(fixture);
    })
    .expect("test thread");
}

#[test]
fn production_online_backup_omits_wal_start_and_dead_prefix_then_restores() {
    on_big_stack(|| {
        let fixture = Fixture::new_with_tiny_wal();
        let repo = fixture
            .db
            .get_db("app")
            .expect("app database")
            .get_repo("main")
            .expect("main repo");
        let gate = fixture
            .runtime
            .block_on(super::fixture::bounded("tx gate", repo.tx_gate()))
            .expect("tx gate");
        let wal = fixture
            .runtime
            .block_on(super::fixture::bounded("repo WAL", repo.repo_wal()))
            .expect("repo WAL");
        let initial_pin = fixture
            .runtime
            .block_on(super::fixture::bounded(
                "initial truncate pin",
                repo.acquire_truncation_pin(0),
            ))
            .expect("initial truncate pin");
        fixture.insert_probe_row("clean_a");
        fixture.insert_probe_row("clean_b");
        fixture.insert_probe_row("clean_c");

        let latest_floor = gate.last_committed();
        let keep_latest = fixture
            .runtime
            .block_on(super::fixture::bounded(
                "retain latest WAL version",
                repo.acquire_truncation_pin(latest_floor),
            ))
            .expect("retain latest WAL version");
        drop(initial_pin);
        fixture
            .runtime
            .block_on(super::fixture::bounded(
                "publish real WAL start and clean prefix",
                async {
                    let _ = wal.recover().await?;
                    repo.drainer().drain_all(repo.core()).await?;
                    Ok::<(), DbError>(())
                },
            ))
            .expect("real WAL cleanup");
        let (first_live, active, _) = fixture
            .runtime
            .block_on(super::fixture::bounded("WAL backup bounds", async {
                Ok::<_, DbError>(repo.wal_group().await?.backup_bounds())
            }))
            .expect("WAL backup bounds")
            .expect("file-backed WAL bounds");
        assert!(first_live > 0, "cleanup must advance the live WAL start");
        assert!(
            first_live < active,
            "tiny segments must leave a live suffix"
        );

        let wal_dir = fixture.repo_wal_dir();
        assert!(
            wal_dir.join("WAL_START").is_file(),
            "truncate must install the real marker"
        );
        let obsolete = first_live - 1;
        let obsolete_stem = format!("{obsolete:08}");
        let obsolete_wal = wal_dir.join(format!("{obsolete_stem}.wal"));
        let obsolete_meta = wal_dir.join(format!("{obsolete_stem}.meta"));
        assert!(
            !obsolete_wal.exists(),
            "cleanup removed the obsolete WAL first"
        );
        assert!(
            !obsolete_meta.exists(),
            "cleanup removed the obsolete sidecar first"
        );
        fs::write(&obsolete_wal, b"corrupt obsolete WAL").expect("re-create dead WAL");
        fs::write(&obsolete_meta, b"corrupt obsolete sidecar").expect("re-create dead sidecar");
        fs::write(wal_dir.join("WAL_START.tmp"), b"interrupted marker bytes")
            .expect("re-create marker temp");
        let sealed_rows = fixture.probe_rows();

        let run_state = Arc::new(PortRunState::new());
        let port = EngineBackupPort::new(
            Arc::clone(&fixture.db),
            fixture.workspace.clone(),
            fixture.runtime.handle().clone(),
            run_state,
        );
        let report = run_online_backup(
            &port,
            &fixture.workspace,
            &fixture.dest_root,
            &CancelFlag::default(),
            &mut BackupProgress::new(),
            &CopyOptions::default(),
            &production_seal_cap(),
        )
        .expect("production online backup");
        drop(keep_latest);
        verify_manifest(&report.dest_dir).expect("production snapshot verifies");
        let raw = fs::read_to_string(report.dest_dir.join("manifest.json")).expect("manifest");
        let decoded = manifest::decode(&raw).expect("decode manifest");
        let point = decoded
            .consistency
            .expect("online consistency")
            .per_repo
            .get("app/main")
            .cloned()
            .expect("captured repo point");
        assert_eq!(point.first_segment, Some(first_live));
        assert!(point.first_segment.unwrap_or_default() > 0);

        let copied_wal = report.dest_dir.join("repos/main.shamirwal");
        assert!(
            !copied_wal.join("WAL_START").exists(),
            "marker is not WAL payload"
        );
        assert!(
            !copied_wal.join("WAL_START.tmp").exists(),
            "interrupted marker temp is not WAL payload"
        );
        assert!(
            !copied_wal.join(format!("{obsolete_stem}.wal")).exists(),
            "dead WAL below first_segment is excluded"
        );
        assert!(
            !copied_wal.join(format!("{obsolete_stem}.meta")).exists(),
            "dead sidecar below first_segment is excluded"
        );

        let restore =
            restore_with_probe(&report.dest_dir, &fixture.target_data_dir(), false, |_| {
                panic!("legacy liveness probe must not run for an online snapshot");
            })
            .expect("restore production snapshot");
        assert!(restore.files_restored > 0);
        assert_eq!(
            boot_probe_rows(&fixture),
            sealed_rows,
            "live data restores intact"
        );
        drop(port);
        drop(gate);
        drop(wal);
        drop(repo);
        drop(fixture);
    })
    .expect("test thread");
}

#[test]
fn removed_wal_prefix_restores_rows_and_keeps_the_active_suffix() {
    cleaned_wal_snapshot_restores(false);
}

#[test]
fn fully_cleaned_empty_active_restores_rows_and_accepts_a_new_write() {
    cleaned_wal_snapshot_restores(true);
}

fn cleaned_wal_snapshot_restores(fully_cleaned: bool) {
    on_big_stack(move || {
        let fixture = Fixture::new_with_tiny_wal();
        let repo = fixture
            .db
            .get_db("app")
            .expect("app database")
            .get_repo("main")
            .expect("main repo");
        let gate = fixture
            .runtime
            .block_on(super::fixture::bounded("tx gate", repo.tx_gate()))
            .expect("tx gate");
        let wal = fixture
            .runtime
            .block_on(super::fixture::bounded("repo WAL", repo.repo_wal()))
            .expect("repo WAL");
        let _pin = fixture
            .runtime
            .block_on(super::fixture::bounded(
                "truncate pin",
                repo.acquire_truncation_pin(0),
            ))
            .expect("truncate pin");
        for row in ["clean_a", "clean_b", "clean_c"] {
            fixture.insert_probe_row(row);
        }

        let latest_floor = gate.last_committed();
        let keep_latest = if fully_cleaned {
            None
        } else {
            Some(
                fixture
                    .runtime
                    .block_on(super::fixture::bounded(
                        "retain final WAL version",
                        repo.acquire_truncation_pin(latest_floor),
                    ))
                    .expect("retain final WAL version"),
            )
        };
        drop(_pin);
        fixture
            .runtime
            .block_on(super::fixture::bounded(
                "seed the production drainer and clean WAL",
                async {
                    let _ = wal.recover().await?;
                    repo.drainer().drain_all(repo.core()).await?;
                    Ok::<(), DbError>(())
                },
            ))
            .expect("finished WAL cleanup");
        let (first_live, active, min_positive) = fixture
            .runtime
            .block_on(super::fixture::bounded("WAL bounds", async {
                Ok::<_, DbError>(repo.wal_group().await?.backup_bounds())
            }))
            .expect("WAL bounds")
            .expect("file-backed WAL bounds");
        assert!(first_live > 0, "a sealed WAL prefix must have been removed");
        assert!(
            first_live <= active,
            "active segment is in the live WAL range"
        );
        let recovered = fixture
            .runtime
            .block_on(super::fixture::bounded("read cleaned WAL", wal.recover()))
            .expect("read cleaned WAL");
        if fully_cleaned {
            assert_eq!(first_live, active, "only the active segment remains");
            assert_eq!(min_positive, None, "the surviving active segment is empty");
            assert!(recovered.is_empty(), "the surviving active WAL is empty");
        } else {
            assert!(
                first_live < active,
                "one kept WAL entry remains in the active suffix"
            );
            assert_eq!(min_positive, Some(latest_floor));
            assert_eq!(
                recovered.iter().map(|entry| entry.commit_version).max(),
                Some(latest_floor),
                "the last committed version remains in the suffix"
            );
        }

        let snapshot = fixture.capture_snapshot_after_retention();
        drop(keep_latest);
        snapshot.assert_verifies();
        let raw = fs::read_to_string(snapshot.dir.join("manifest.json")).expect("manifest");
        let manifest = manifest::decode(&raw).expect("decode manifest");
        let consistency = manifest.consistency.expect("online consistency");
        let point = consistency.per_repo.get("app/main").expect("captured repo");
        assert!(point.wal_position > 0);
        assert_eq!(point.first_segment, Some(first_live));
        assert!(
            point.journal_from.is_some(),
            "the captured V* has retained-journal provenance"
        );
        if fully_cleaned {
            assert_eq!(point.journal_from, point.wal_position.checked_add(1));
        }
        let wal_section = manifest.wal.expect("online WAL section");
        let wal_dir_entry = wal_section
            .dirs
            .into_iter()
            .find(|dir| dir.repo == "app/main")
            .expect("repo WAL listing");
        let expected_segments: Vec<u64> = if fully_cleaned {
            vec![active]
        } else {
            (first_live..=active).collect()
        };
        let actual_segments: Vec<u64> = wal_dir_entry
            .segments
            .iter()
            .map(|segment| segment.seq)
            .collect();
        assert!(
            actual_segments == expected_segments,
            "snapshot WAL segments {actual_segments:?} do not match expected {expected_segments:?}"
        );

        let report = run_restore(&fixture).expect("online WAL restore");
        assert!(report.files_restored > 0);
        let restored_rows = fixture
            .runtime
            .block_on(super::fixture::bounded("restored read and write", async {
                let db = ShamirDb::init(SystemStoreConfig::Fjall(
                    fixture.target_data_dir().join(SYSTEM_DIR),
                ))
                .await?;
                let boot = super::fixture::read_rows_in(&db, "app", "main", "rows").await?;
                assert_eq!(boot, snapshot.sealed_rows, "restored rows equal V*");
                assert!(
                    !boot.contains(&"after_seal".to_string()),
                    "the new source write after V* must not appear in the restore"
                );
                let inserted =
                    super::fixture::insert_row_in(&db, "app", "main", "rows", "after_restore")
                        .await?;
                assert!(inserted > 0, "the restored repo remains writable");
                let restored_rows =
                    super::fixture::read_rows_in(&db, "app", "main", "rows").await?;
                Ok::<_, DbError>(restored_rows)
            }))
            .expect("restored engine read and write");
        assert!(restored_rows.contains(&"after_restore".to_string()));

        drop(gate);
        drop(wal);
        drop(fixture);
    })
    .expect("test thread");
}

fn captured_point(snapshot_dir: &Path) -> u64 {
    let raw = fs::read_to_string(snapshot_dir.join("manifest.json")).expect("read manifest");
    let decoded = manifest::decode(&raw).expect("decode manifest");
    decoded
        .consistency
        .expect("v2 consistency section")
        .per_repo
        .get("app/main")
        .expect("captured repo row")
        .wal_position
}

/// Store contents ABOVE the recorded point are REFUSED, fail-closed: the
/// staged store is replaced with a fresh copy of the live store AFTER the
/// post-seal write `after_seal` (the staged WAL and the manifest's
/// recorded point `V*` stay untouched, the manifest re-hashed so the
/// verifier accepts). Strict replay checks the version read from the
/// opened store against `V*` BEFORE applying any WAL entry, so restore
/// REFUSES with the typed `ReplayToError::Recovery` wrapping a
/// `DbError::Validation` whose message is exactly the expected-version
/// mismatch, the absent fresh target stays absent and no staged/rollback
/// sibling is left behind.
#[test]
fn store_contents_above_recorded_point_are_refused_fail_closed_on_restore() {
    on_big_stack(|| {
        let fixture = Fixture::new();
        let snapshot = fixture.capture_snapshot(false);
        let recorded = captured_point(&snapshot.dir);
        snapshot.stage_above_v_star_store(&fixture);
        assert_eq!(
            captured_point(&snapshot.dir),
            recorded,
            "the captured point V* must be unchanged by the store replacement"
        );
        snapshot.assert_verifies();

        match run_restore(&fixture) {
            Ok(report) => {
                panic!("replay against a store above the recorded point must refuse: {report:?}")
            }
            Err(RestoreError::Replay { repo, source }) => {
                assert_eq!(repo, "app/main", "the refusal must name the repository");
                match &*source {
                    ReplayToError::Recovery(DbError::Validation(message)) => {
                        assert_expected_version_mismatch(message, recorded);
                    }
                    other => panic!(
                        "expected Recovery(Validation(expected-version mismatch)), \
                         got: {other}"
                    ),
                }
            }
            Err(other) => panic!("expected RestoreError::Replay, got: {other}"),
        }
        assert_clean_refusal(&fixture);

        drop(fixture);
    })
    .expect("test thread");
}

/// The validation message must be exactly the strict-replay expected-
/// version mismatch: `strict WAL replay: expected version {v_star}, got
/// committed {committed}, allocated {allocated}; {why}` with `v_star == recorded`
/// and the store-opened versions equal to each other and ABOVE `recorded`
/// (the live store carries the post-seal commit). The committed/allocated
/// values are parsed from the message, not assumed.
fn assert_expected_version_mismatch(message: &str, recorded: u64) {
    let prefix = format!("strict WAL replay: expected version {recorded}, got committed ");
    let rest = message.strip_prefix(&prefix).unwrap_or_else(|| {
        panic!("expected the expected-version mismatch naming V*={recorded}, got: {message:?}")
    });
    let (committed, allocated) = rest
        .split_once(", allocated ")
        .unwrap_or_else(|| panic!("missing allocated version: {message:?}"));
    let (allocated, why) = allocated
        .split_once("; ")
        .unwrap_or_else(|| panic!("missing reason: {message:?}"));
    assert!(why.contains("outside a transaction"), "{message:?}");
    let committed: u64 = committed.parse().expect("committed version");
    let allocated: u64 = allocated.parse().expect("allocated version");
    assert_eq!(
        committed, allocated,
        "the store-opened versions must agree: {message:?}"
    );
    assert!(
        committed > recorded,
        "the store's versions must sit above V*: {message:?}"
    );
}

/// The captured repository's store directory is missing from the snapshot
/// (ONLY the store removed — the WAL directory and its manifest listing
/// stay; the manifest is re-hashed so verification passes): the
/// consistency check refuses with the typed `RestoreError::Consistency`,
/// and the fresh target stays absent with staging cleaned.
#[test]
fn missing_captured_store_dir_refuses_consistency() {
    on_big_stack(|| {
        let fixture = Fixture::new();
        let snapshot = fixture.capture_snapshot(false);
        snapshot.drop_captured_store_dir();
        snapshot.assert_verifies();

        match run_restore(&fixture) {
            Ok(report) => panic!("a missing captured repo directory must refuse: {report:?}"),
            Err(RestoreError::Consistency { repo, .. }) => {
                assert_eq!(repo, "app/main", "the refusal must name the repository");
            }
            Err(other) => panic!("expected RestoreError::Consistency, got: {other}"),
        }
        assert_clean_refusal(&fixture);

        drop(fixture);
    })
    .expect("test thread");
}
