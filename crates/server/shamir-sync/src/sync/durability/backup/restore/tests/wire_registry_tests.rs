//! CI regression tests for `restore::wire_registry::validate_staged_wire_tables`.
//!
//! Mirrors the acceptance contract documented on that function: an absent
//! `wire_tables.mpack` and an empty one both pass; a valid MessagePack map
//! of `"db.repo"` string keys to arrays of table-name strings decodes; the
//! same map with non-string (u32) values refuses typed as
//! [`RestoreError::Consistency`] naming the pseudo-repository
//! `(wire_tables)`.

use std::time::Duration;

use super::super::wire_registry::validate_staged_wire_tables;
use crate::sync::durability::backup::restore::RestoreError;
use serde::ser::SerializeMap;
use serde::{Serialize, Serializer};
use shamir_types::types::value::QueryValue;
use tempfile::TempDir;

const REAL_DATA_ROOT_ENTRIES: [&str; 22] = [
    "__system__",
    "shamir_db_meta.redb",
    "users",
    "server_meta",
    "cache",
    "counters",
    "audit",
    "audit_checkpoint",
    "api_tokens",
    "audit.log",
    "manifest.json",
    "backup.meta.json",
    "shamir_db_default_main.redb",
    "bootstrap_token.txt",
    "format.stamp",
    ".logical-import-receipt.json",
    ".shamir.lock",
    "wire_tables.mpack",
    "format.stamp.tmp",
    "shamir_db_meta.redb.shamirwal",
    "shamir_db_default_main.redb.shamirwal",
    ".shamir_restore_epoch",
];

#[test]
fn pinned_real_data_root_entries_are_refused_and_match_production() {
    // Removing a production name or adding a system store without pinning it would break this regression.
    assert_eq!(
        REAL_DATA_ROOT_ENTRIES.len(),
        shamir_db::RESERVED_DB_NAMES.len()
    );
    assert_eq!(
        REAL_DATA_ROOT_ENTRIES.as_slice(),
        &shamir_db::RESERVED_DB_NAMES,
        "removing a production name or adding a system store without updating the pin must fail",
    );
    for name in REAL_DATA_ROOT_ENTRIES {
        let repo = super::super::catalogue::CapturedRepo {
            db: "ordinary_db".into(),
            repo: "repo".into(),
            store_dir: format!("{name}/repo"),
            wal: (format!("wal-{name}/wal"), 0),
            v_star: 0,
            journal_from: None,
        };
        assert!(
            super::super::catalogue::reject_reserved_store_route(&repo).is_err(),
            "{name}"
        );
        assert!(
            super::super::catalogue::reject_reserved_wal_dir(Some(name), &repo).is_err(),
            "{name}"
        );
    }
    // Catches prefix/substring matching that would reserve valid near-miss filenames.
    let near_misses = ["manifest.jsonx", "xbackup.meta.json"];
    for name in near_misses {
        let repo = super::super::catalogue::CapturedRepo {
            db: "ordinary_db".into(),
            repo: "repo".into(),
            store_dir: format!("{name}/repo"),
            wal: (format!("wal-{name}/wal"), 0),
            v_star: 0,
            journal_from: None,
        };
        assert!(
            super::super::catalogue::reject_reserved_store_route(&repo).is_ok(),
            "{name}"
        );
        assert!(
            super::super::catalogue::reject_reserved_wal_dir(Some(name), &repo).is_ok(),
            "{name}"
        );
    }
}

#[test]
fn reserved_store_components_match_shared_names_exactly() {
    // Removing a reserved store-route refusal while the independent pin still exists must fail this predicate test.
    for name in shamir_db::RESERVED_DB_NAMES {
        let repo = super::super::catalogue::CapturedRepo {
            db: "ordinary_db".into(),
            repo: "repo".into(),
            store_dir: format!("{name}/repo"),
            wal: (format!("wal-{name}/wal"), 0),
            v_star: 0,
            journal_from: None,
        };
        assert!(super::super::catalogue::reject_reserved_store_route(&repo)
            .unwrap_err()
            .to_string()
            .contains(name));
    }
}

#[test]
fn store_route_accepts_ordinary_and_case_variant_components() {
    // An always-refuse implementation or case-folded literal route check must fail these positive controls.
    let repo = super::super::catalogue::CapturedRepo {
        db: "ordinary_db".into(),
        repo: "repo".into(),
        store_dir: "ordinary/repo".into(),
        wal: ("ordinary/wal".into(), 0),
        v_star: 0,
        journal_from: None,
    };
    assert!(super::super::catalogue::reject_reserved_store_route(&repo).is_ok());
    let case_variant = super::super::catalogue::CapturedRepo {
        store_dir: "Manifest.JSON/repo".into(),
        ..repo
    };
    // Shared classification reserves this case variant, while restore routes deliberately match exact spellings.
    assert!(shamir_db::is_reserved_db_name("Manifest.JSON"));
    assert!(super::super::catalogue::reject_reserved_store_route(&case_variant).is_ok());
}

#[test]
fn default_main_route_exception_is_exact() {
    // This exercises the guard seam only, not the public restore route. A public fixture must be a fully verified online ManifestV2 and survive replay: verification requires a non-empty WAL segment listing (including at V*=0), while restore invokes replay_to for every captured repo. Thus a zero-segment WAL cannot reach the guard through restore_with_probe; constructing a meaningful positive fixture also requires a replay-valid Fjall store/WAL and catalogue replay scope.
    // Catches an always-refuse implementation and verifies the launcher-produced default/main store/WAL sibling pair remains allowed.
    let exact = super::super::catalogue::CapturedRepo {
        db: "default".into(),
        repo: "main".into(),
        store_dir: "shamir_db_default_main.redb".into(),
        wal: ("shamir_db_default_main.redb.shamirwal".into(), 0),
        v_star: 0,
        journal_from: None,
    };
    assert!(super::super::catalogue::reject_reserved_store_route(&exact).is_ok());
    assert!(super::super::catalogue::reject_reserved_wal_dir(
        Some("shamir_db_default_main.redb.shamirwal"),
        &exact
    )
    .is_ok());

    // Catches first-component-only store/WAL checks: both descendants follow the verifier's exact sibling derivation.
    let descendant = super::super::catalogue::CapturedRepo {
        store_dir: "shamir_db_default_main.redb/nested".into(),
        wal: ("shamir_db_default_main.redb/nested.shamirwal".into(), 0),
        ..exact.clone()
    };
    assert!(super::super::catalogue::reject_reserved_store_route(&descendant).is_err());
    // Catches bypassing the first-component WAL check for a descendant route.
    assert!(super::super::catalogue::reject_reserved_wal_dir(
        Some("shamir_db_default_main.redb"),
        &descendant
    )
    .is_err());

    // Catches widening the exception to another captured tuple on the exact store/WAL routes.
    let wrong_tuple = super::super::catalogue::CapturedRepo {
        db: "other".into(),
        repo: "main".into(),
        ..exact.clone()
    };
    assert!(super::super::catalogue::reject_reserved_store_route(&wrong_tuple).is_err());
    assert!(super::super::catalogue::reject_reserved_wal_dir(
        Some("shamir_db_default_main.redb.shamirwal"),
        &wrong_tuple
    )
    .is_err());

    // Catches case-folded alias admission on matching store/WAL routes that collide on case-insensitive filesystems.
    let case_alias = super::super::catalogue::CapturedRepo {
        store_dir: "Shamir_Db_Default_Main.Redb".into(),
        wal: ("Shamir_Db_Default_Main.Redb.shamirwal".into(), 0),
        ..exact
    };
    assert!(super::super::catalogue::reject_reserved_store_route(&case_alias).is_err());
    assert!(super::super::catalogue::reject_reserved_wal_dir(
        Some("Shamir_Db_Default_Main.Redb.shamirwal"),
        &case_alias
    )
    .is_err());
}

#[test]
fn wal_route_reserved_components_are_literal_and_case_sensitive() {
    // Removing literal reserved-route refusal fails below; the shortened reason assertion survives message edits.
    let repo = super::super::catalogue::CapturedRepo {
        db: "ordinary_db".into(),
        repo: "repo".into(),
        store_dir: "ordinary/store".into(),
        wal: ("users/wal".into(), 0),
        v_star: 0,
        journal_from: None,
    };
    // A normalized comparison would wrongly reject the case variant used by server-produced routes.
    for name in shamir_db::RESERVED_DB_NAMES {
        assert!(
            super::super::catalogue::reject_reserved_wal_dir(Some(name), &repo)
                .unwrap_err()
                .to_string()
                .contains(name)
        );
    }
    let error = super::super::catalogue::reject_reserved_wal_dir(Some("users"), &repo).unwrap_err();
    assert!(matches!(error, RestoreError::Consistency { .. }));
    // Pin the error kind and useful identifiers, not a sentence that may be edited.
    if let RestoreError::Consistency { reason, .. } = error {
        assert!(reason.contains("wal_dir"));
        assert!(reason.contains("users"));
    }
    assert!(super::super::catalogue::reject_reserved_wal_dir(Some("Users"), &repo).is_ok());
    assert!(super::super::catalogue::reject_reserved_wal_dir(None, &repo).is_ok());
}

#[test]
fn nameless_catalogue_database_row_is_typed_corruption() {
    // Catches silently skipping malformed decoded rows, which could hide corrupted catalogue state.
    let mut row = shamir_types::types::common::new_map();
    row.insert("other".to_string(), QueryValue::Str("value".to_string()));
    let error =
        super::super::catalogue::validate_catalogue_db_name_records(&[QueryValue::Map(row)])
            .expect_err("nameless row is catalogue corruption");
    assert!(matches!(
        error,
        RestoreError::Catalogue(shamir_db::DbError::Validation(_))
    ));
}

#[test]
fn case_insensitive_duplicate_database_rows_are_refused() {
    let row = |name: &str| {
        let mut fields = shamir_types::types::common::new_map();
        fields.insert("name".into(), QueryValue::Str(name.into()));
        QueryValue::Map(fields)
    };
    let error =
        super::super::catalogue::validate_catalogue_db_name_records(&[row("Alpha"), row("alpha")])
            .expect_err("restore route must reject case-insensitive duplicates");
    assert!(matches!(
        error,
        RestoreError::Catalogue(shamir_db::DbError::Validation(_))
    ));
    assert!(error.to_string().contains("ignoring ASCII case"));
}

#[test]
fn case_insensitive_duplicate_rows_are_refused_by_staged_catalogue_scan() {
    let row = |name: &str| {
        let mut fields = shamir_types::types::common::new_map();
        fields.insert("name".into(), QueryValue::Str(name.into()));
        QueryValue::Map(fields)
    };
    assert!(
        super::super::catalogue::validate_catalogue_db_name_records(&[row("Alpha"), row("alpha")])
            .is_err()
    );
    let stage = TempDir::new().expect("temp dir");
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("catalogue creation runtime");
    runtime.block_on(async {
        let store = shamir_db::shamir_db::system_store::SystemStore::init(
            shamir_db::shamir_db::system_store::SystemStoreConfig::Fjall(
                stage.path().join("shamir_db_meta.redb"),
            ),
        )
        .await
        .expect("initialize staged catalogue");
        for name in ["Alpha", "alpha"] {
            let mut record = shamir_types::types::common::new_map();
            record.insert("name".to_string(), QueryValue::Str(name.to_string()));
            store
                .save_database(
                    name,
                    &QueryValue::Map(record),
                    &shamir_db::access::ResourceMeta::default(),
                )
                .await
                .expect("inject duplicate catalogue row");
        }
        drop(store);
    });
    drop(runtime);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("catalogue scan runtime");
    let error = runtime
        .block_on(super::super::catalogue::validate_staged_db_names(
            stage.path(),
        ))
        .expect_err("staged restore catalogue must reject case-insensitive duplicate");
    assert!(matches!(
        error,
        RestoreError::Catalogue(shamir_db::DbError::Validation(_))
    ));
    assert!(error.to_string().contains("ignoring ASCII case"));
}

#[test]
fn staged_catalogue_name_scan_refuses_reserved_database_rows() {
    let stage = TempDir::new().expect("temp dir");
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("catalogue creation runtime");
    runtime.block_on(async {
        let store = shamir_db::shamir_db::system_store::SystemStore::init(
            shamir_db::shamir_db::system_store::SystemStoreConfig::Fjall(
                stage.path().join("shamir_db_meta.redb"),
            ),
        )
        .await
        .expect("initialize staged catalogue");
        let mut record = shamir_types::types::common::new_map();
        record.insert("name".to_string(), QueryValue::Str("users".to_string()));
        store
            .save_database(
                "users",
                &QueryValue::Map(record),
                &shamir_db::access::ResourceMeta::default(),
            )
            .await
            .expect("inject legacy reserved row");
        drop(store);
    });
    drop(runtime);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("catalogue scan runtime");
    let error = runtime
        .block_on(super::super::catalogue::validate_staged_db_names(
            stage.path(),
        ))
        .expect_err("reserved catalogue row must refuse");
    assert!(matches!(
        &error,
        RestoreError::Catalogue(shamir_db::DbError::Validation(_))
    ));
    assert!(error
        .to_string()
        .contains("database name 'users' is reserved by the server"));
}

#[tokio::test]
async fn staged_catalogue_file_is_refused_as_wrong_type() {
    // Catches treating a present non-directory catalogue as absent after a copy walk ignores its type.
    let stage = TempDir::new().expect("temp dir");
    std::fs::write(stage.path().join("shamir_db_meta.redb"), b"not a directory")
        .expect("write wrong-type catalogue");
    let error = super::super::catalogue::validate_staged_db_names(stage.path())
        .await
        .expect_err("wrong-type catalogue must refuse");
    assert!(matches!(error, RestoreError::Consistency { .. }));
}

#[test]
fn staged_catalogue_name_scan_refuses_portable_invalid_rows() {
    // Scan each invalid row alone so catalogue sort order cannot mask which
    // portability rule rejected it.
    for (name, rule) in [
        ("CON.txt", "Windows device name"),
        ("ending.", "dot or space"),
        ("ending ", "dot or space"),
    ] {
        let stage = TempDir::new().expect("temp dir");
        let creation_runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("catalogue creation runtime");
        creation_runtime.block_on(async {
            let store = shamir_db::shamir_db::system_store::SystemStore::init(
                shamir_db::shamir_db::system_store::SystemStoreConfig::Fjall(
                    stage.path().join("shamir_db_meta.redb"),
                ),
            )
            .await
            .expect("initialize staged catalogue");
            let mut record = shamir_types::types::common::new_map();
            record.insert("name".to_string(), QueryValue::Str(name.to_string()));
            store
                .save_database(
                    name,
                    &QueryValue::Map(record),
                    &shamir_db::access::ResourceMeta::default(),
                )
                .await
                .expect("inject portable-invalid row");
            drop(store);
        });
        drop(creation_runtime);

        let scan_runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("catalogue scan runtime");
        let error = scan_runtime
            .block_on(super::super::catalogue::validate_staged_db_names(
                stage.path(),
            ))
            .expect_err("staged route rejects portable-invalid row");
        match error {
            RestoreError::Catalogue(shamir_db::DbError::Validation(message)) => {
                assert!(message.contains(rule), "{name:?}: {message}");
            }
            other => panic!("expected typed database-name validation error, got {other:?}"),
        }
    }
}

#[test]
fn staged_catalogue_name_scan_accepts_internal_and_non_reserved_rows() {
    let stage = TempDir::new().expect("temp dir");
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("catalogue creation runtime");
    let rows = runtime.block_on(async {
        let store = shamir_db::shamir_db::system_store::SystemStore::init(
            shamir_db::shamir_db::system_store::SystemStoreConfig::Fjall(
                stage.path().join("shamir_db_meta.redb"),
            ),
        )
        .await
        .expect("initialize staged catalogue");
        for name in ["__system__", "users2", "system"] {
            let mut record = shamir_types::types::common::new_map();
            record.insert("name".to_string(), QueryValue::Str(name.to_string()));
            store
                .save_database(
                    name,
                    &QueryValue::Map(record),
                    &shamir_db::access::ResourceMeta::default(),
                )
                .await
                .expect("inject catalogue row");
        }
        let rows = store.load_databases().await.expect("load catalogue rows");
        drop(store);
        rows
    });
    drop(runtime);
    assert!(rows
        .iter()
        .any(|row| row.get("name").and_then(QueryValue::as_str) == Some("__system__")));
    assert!(rows
        .iter()
        .any(|row| row.get("name").and_then(QueryValue::as_str) == Some("users2")));
    assert!(rows
        .iter()
        .any(|row| row.get("name").and_then(QueryValue::as_str) == Some("system")));
    assert!(super::super::catalogue::validate_catalogue_db_name_records(&rows).is_ok());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("catalogue scan runtime");
    let result = runtime.block_on(super::super::catalogue::validate_staged_db_names(
        stage.path(),
    ));
    assert!(
        result.is_ok(),
        "internal system and system allow-list rows pass: {result:?}"
    );
}

/// Bounded so a wedged `tokio::fs::read` cannot hang CI.
const CALL_TIMEOUT: Duration = Duration::from_secs(10);

/// Encode `map` as MessagePack bytes the way the boot decoder would
/// accept a snapshot.
fn encode(map: &std::collections::BTreeMap<String, Vec<String>>) -> Vec<u8> {
    let mut buf = Vec::new();
    rmp_serde::encode::write(&mut buf, map).expect("encoding a valid map cannot fail");
    buf
}

#[tokio::test]
async fn absent_registry_is_accepted() {
    let stage = TempDir::new().expect("temp dir");
    let result = tokio::time::timeout(CALL_TIMEOUT, validate_staged_wire_tables(stage.path()))
        .await
        .expect("validation must not hang");
    assert!(
        result.is_ok(),
        "absent registry must be accepted: {result:?}"
    );
}

#[tokio::test]
async fn empty_registry_is_accepted() {
    let stage = TempDir::new().expect("temp dir");
    std::fs::write(stage.path().join("wire_tables.mpack"), b"").expect("write empty file");
    let result = tokio::time::timeout(CALL_TIMEOUT, validate_staged_wire_tables(stage.path()))
        .await
        .expect("validation must not hang");
    assert!(
        result.is_ok(),
        "empty registry must be accepted: {result:?}"
    );
}

#[tokio::test]
async fn valid_string_map_is_accepted() {
    let stage = TempDir::new().expect("temp dir");
    let mut map = std::collections::BTreeMap::new();
    map.insert(
        String::from("db.alpha"),
        vec![String::from("users"), String::from("sessions")],
    );
    map.insert(String::from("db.beta"), Vec::new());
    std::fs::write(stage.path().join("wire_tables.mpack"), encode(&map)).expect("write registry");
    let result = tokio::time::timeout(CALL_TIMEOUT, validate_staged_wire_tables(stage.path()))
        .await
        .expect("validation must not hang");
    assert!(result.is_ok(), "valid map must decode: {result:?}");
}

#[tokio::test]
async fn non_string_values_refuse_typed_consistency() {
    let stage = TempDir::new().expect("temp dir");
    // Same top-level shape, but the per-repo values are u32s instead of
    // arrays of strings — the boot decoder must reject this shape.
    let mut map = std::collections::BTreeMap::new();
    map.insert(String::from("db.alpha"), 7u32);
    let bytes = {
        let mut buf = Vec::new();
        rmp_serde::encode::write(&mut buf, &map).expect("encoding cannot fail");
        buf
    };
    std::fs::write(stage.path().join("wire_tables.mpack"), bytes).expect("write registry");
    let result = tokio::time::timeout(CALL_TIMEOUT, validate_staged_wire_tables(stage.path()))
        .await
        .expect("validation must not hang");
    match result {
        Err(RestoreError::Consistency { repo, reason: _ }) => {
            assert_eq!(repo, "(wire_tables)");
        }
        other => panic!("expected RestoreError::Consistency, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// Hostile-input cases for `validate_staged_wire_tables` (task #2152 port).
// Every seed comes from the crate's own serde MessagePack encoder; the
// oracle for damaged or random bytes is the SAME shape decode the boot
// decoder performs, because this module's documented scope is shape
// compatibility with the boot decoder — nothing stricter.
// ---------------------------------------------------------------------------

/// Registry seed used by the hostile-input cases below.
fn seed_map() -> std::collections::BTreeMap<String, Vec<String>> {
    std::collections::BTreeMap::from([
        (String::from("db.alpha"), vec![String::from("users")]),
        (
            String::from("db.beta"),
            vec![String::from("sessions"), String::from("roles")],
        ),
    ])
}

/// Write `bytes` as the staged registry in a fresh temporary stage.
fn stage_with(bytes: &[u8]) -> TempDir {
    let stage = TempDir::new().expect("temp dir");
    std::fs::write(stage.path().join("wire_tables.mpack"), bytes).expect("write registry");
    stage
}

async fn validate_case(
    stage: &TempDir,
) -> Result<Result<(), RestoreError>, tokio::time::error::Elapsed> {
    tokio::time::timeout(CALL_TIMEOUT, validate_staged_wire_tables(stage.path())).await
}

/// The only production refusal for a bad staged registry: typed
/// `Consistency` naming the `(wire_tables)` pseudo-repository.
fn refused(result: &Result<(), RestoreError>) -> bool {
    matches!(result, &Err(RestoreError::Consistency { ref repo, .. }) if repo == "(wire_tables)")
}

/// Independent shape-decode oracle mirroring the boot decoder's acceptance:
/// a MessagePack map of string keys to arrays of table-name strings.
fn shape_decode(bytes: &[u8]) -> bool {
    rmp_serde::from_slice::<std::collections::BTreeMap<String, Vec<String>>>(bytes).is_ok()
}

/// Deterministic xorshift64* byte strings (std only; the fixed seed keeps
/// every case reproducible).
fn random_registry_inputs(seed: u64, count: usize, max_len: usize) -> Vec<Vec<u8>> {
    let mut state = (seed ^ 0x9E37_79B9_7F4A_7C15) | 1;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state.wrapping_mul(0x2545_F491_4F6C_DD1D)
    };
    (0..count)
        .map(|_| {
            let len = (next() as usize) % (max_len + 1);
            (0..len).map(|_| next() as u8).collect()
        })
        .collect()
}

/// Serializer declaring a huge map length but emitting a single pair, via
/// serde's real map API — no MessagePack tag or offset is authored here.
struct HugeDeclaredMap;
impl Serialize for HugeDeclaredMap {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(u32::MAX as usize))?;
        map.serialize_entry("db.alpha", &["users"])?;
        map.end()
    }
}

#[tokio::test]
async fn declared_huge_map_refuses() {
    let bytes = {
        let mut buf = Vec::new();
        rmp_serde::encode::write(&mut buf, &HugeDeclaredMap).expect("serde MessagePack encode");
        buf
    };
    let stage = stage_with(&bytes);
    let outcome = validate_case(&stage).await.expect("watchdog");
    assert!(
        refused(&outcome),
        "a declared-huge map must fail the shape decode and refuse typed: {outcome:?}"
    );
}

#[tokio::test]
async fn non_string_key_refuses() {
    let bytes = {
        let mut buf = Vec::new();
        rmp_serde::encode::write(
            &mut buf,
            &std::collections::BTreeMap::from([(7u32, vec![String::from("users")])]),
        )
        .expect("encoding cannot fail");
        buf
    };
    let stage = stage_with(&bytes);
    let outcome = validate_case(&stage).await.expect("watchdog");
    assert!(
        refused(&outcome),
        "a numeric map key must be typed Consistency (wire_tables): {outcome:?}"
    );
}

/// FINDING for the owner (task #2152, deliberate behavior — characterization):
/// duplicate table names WITHIN one repo's array decode fine both here and
/// at boot, and this module's documented scope is shape compatibility with
/// the boot decoder only, so a staged registry with a duplicated name is
/// ACCEPTED. This test pins that current mirror behavior; tightening
/// duplicate-name validation belongs to the boot decoder's owner, not to
/// this mirror.
#[tokio::test]
async fn duplicate_table_names_are_accepted_by_the_shape_mirror() {
    let value = std::collections::BTreeMap::from([(
        String::from("db.dup"),
        vec![String::from("same"), String::from("same")],
    )]);
    let bytes = {
        let mut buf = Vec::new();
        rmp_serde::encode::write(&mut buf, &value).expect("encoding cannot fail");
        buf
    };
    let stage = stage_with(&bytes);
    let outcome = validate_case(&stage).await.expect("watchdog");
    assert!(
        outcome.is_ok(),
        "the shape mirror must accept exactly what the boot decoder accepts: {outcome:?}"
    );
}

/// FINDING for the owner (task #2152, deliberate behavior — characterization):
/// `rmp_serde::from_slice` (the boot decoder's decode) tolerates TRAILING
/// bytes after the top-level map, and the mirror inherits that tolerance by
/// design. Pins the current behavior.
#[tokio::test]
async fn trailing_bytes_are_accepted_by_the_shape_mirror() {
    let mut bytes = {
        let mut buf = Vec::new();
        rmp_serde::encode::write(&mut buf, &seed_map()).expect("encoding cannot fail");
        buf
    };
    let tail = {
        let mut buf = Vec::new();
        rmp_serde::encode::write(&mut buf, &7u32).expect("encoding cannot fail");
        buf
    };
    bytes.extend_from_slice(&tail);
    let stage = stage_with(&bytes);
    let outcome = validate_case(&stage).await.expect("watchdog");
    assert!(
        outcome.is_ok(),
        "the shape mirror must tolerate trailing bytes like the boot decoder: {outcome:?}"
    );
}

#[tokio::test]
async fn prefix_and_replacement_matrices_match_the_shape_oracle() {
    let raw = {
        let mut buf = Vec::new();
        rmp_serde::encode::write(&mut buf, &seed_map()).expect("encoding cannot fail");
        buf
    };
    let mut cases: Vec<(String, Vec<u8>)> = Vec::new();
    for end in 0..raw.len() {
        cases.push((format!("prefix/{end}"), raw[..end].to_vec()));
    }
    for (offset, original) in raw.iter().enumerate() {
        for replacement in [0x00u8, 0xFF, 0x7F, 0x80] {
            if replacement == *original {
                continue;
            }
            let mut mutated = raw.clone();
            mutated[offset] = replacement;
            cases.push((format!("replace/{offset}/0x{replacement:02x}"), mutated));
        }
    }
    for (name, bytes) in cases {
        let stage = stage_with(&bytes);
        let outcome = validate_case(&stage).await.expect("case watchdog");
        let accepted = bytes.is_empty() || shape_decode(&bytes);
        assert!(
            (accepted && outcome.is_ok()) || (!accepted && refused(&outcome)),
            "case `{name}`: expected accepted={accepted}, observed {outcome:?} (len {})",
            bytes.len()
        );
    }
}

#[tokio::test]
async fn random_inputs_match_the_shape_oracle() {
    for (index, bytes) in random_registry_inputs(0x5EED_2152, 64, 64)
        .into_iter()
        .enumerate()
    {
        let stage = stage_with(&bytes);
        let outcome = validate_case(&stage).await.expect("case watchdog");
        let accepted = bytes.is_empty() || shape_decode(&bytes);
        assert!(
            (accepted && outcome.is_ok()) || (!accepted && refused(&outcome)),
            "case `random/{index}`: expected accepted={accepted}, observed {outcome:?} (len {})",
            bytes.len()
        );
    }
}

#[tokio::test]
async fn refusal_leaves_the_staged_registry_unchanged() {
    let mut bytes = {
        let mut buf = Vec::new();
        rmp_serde::encode::write(&mut buf, &seed_map()).expect("encoding cannot fail");
        buf
    };
    bytes.pop();
    let stage = stage_with(&bytes);
    let outcome = validate_case(&stage).await.expect("watchdog");
    assert!(
        refused(&outcome),
        "a truncated registry must refuse typed Consistency: {outcome:?}"
    );
    let entries: Vec<_> = std::fs::read_dir(stage.path())
        .expect("read staged dir")
        .map(|entry| entry.expect("dir entry").file_name())
        .collect();
    assert_eq!(entries.len(), 1, "refusal must not write into the stage");
    assert_eq!(
        std::fs::read(stage.path().join("wire_tables.mpack")).expect("read back"),
        bytes,
        "registry bytes unchanged after refusal"
    );
}
