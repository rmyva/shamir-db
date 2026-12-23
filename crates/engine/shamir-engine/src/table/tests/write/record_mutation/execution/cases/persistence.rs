use crate::db_instance::db_instance::DbInstance;
#[cfg(feature = "fjall")]
use crate::repo::RepoInstance;
#[cfg(feature = "fjall")]
use crate::table::tests::write::record_mutation::execution::shared::write_exec_tests::*;
use crate::table::tests::write::support::touch_id;
#[cfg(feature = "fjall")]
use crate::table::{TableConfig, TableManager};
use futures::StreamExt;
use shamir_engine_repo::repo_types::BoxRepoFactory;
#[cfg(feature = "fjall")]
use shamir_engine_table::test_support::schema_test_helpers::query_value_to_inner_tracked;
#[cfg(feature = "fjall")]
use shamir_query_builder::write::field_dictionary::{FieldResolver, LocalFieldDictionary};
#[cfg(feature = "fjall")]
use shamir_query_builder::write::{self, doc};
#[cfg(feature = "fjall")]
use shamir_query_types::read::FieldId;
use shamir_types::core::interner::InternerQuota;
#[cfg(feature = "fjall")]
use shamir_types::core::interner::TouchInd;
#[cfg(feature = "fjall")]
use shamir_types::types::common::new_map;
#[cfg(feature = "fjall")]
use shamir_types::types::record_id::RecordId;
#[cfg(feature = "fjall")]
use shamir_types::types::value::{InnerValue, QueryValue};
#[cfg(feature = "fjall")]
use std::fs;
#[cfg(feature = "fjall")]
use std::path::{Path, PathBuf};
#[cfg(feature = "fjall")]
use std::rc::Rc;
#[cfg(feature = "fjall")]
use std::time::Duration;
#[cfg(feature = "fjall")]
use tempfile::TempDir;

/// Touch `names` on `tbl`'s LIVE interner strictly in memory — no persist,
/// no `dict_scope` — and snapshot the returned ids into an owned builder
/// scope. Returns the scope plus each name's assigned id so the restart
/// assertion can check the exact mapping that survived, not just presence.
#[cfg(feature = "fjall")]
async fn touch_scope_memory_only(
    tbl: &TableManager,
    names: &[&str],
) -> (Rc<dyn FieldResolver>, Vec<(String, u64)>) {
    let interner = tbl.interner().get().await.unwrap();
    let mut dict = LocalFieldDictionary::new();
    let mut ids = Vec::with_capacity(names.len());
    for name in names {
        let id = match interner.touch_ind(name).expect("live interner touch") {
            TouchInd::Exists(k) | TouchInd::New(k) => k.id(),
        };
        dict.touch(name, FieldId::new(id).expect("nonzero fixture field id"))
            .expect("fixture dictionary touch");
        ids.push((name.to_string(), id));
    }
    (Rc::new(dict), ids)
}

/// Disk-backed fixture (fjall_raw over a tempdir, one `users` table),
/// mirroring the durability suite's `disk_repo` pattern. Returns the repo,
/// the backing path for the crash-style reopen, and the tempdir guard.
#[cfg(feature = "fjall")]
async fn disk_users_repo() -> (RepoInstance, PathBuf, TempDir) {
    let dir = TempDir::new().unwrap();
    let backing = dir.path().join("repo");
    fs::create_dir_all(&backing).unwrap();
    let repo = RepoInstance::from_factory(
        "default".into(),
        BoxRepoFactory::fjall_raw(backing.clone()),
        vec![TableConfig::new("users")],
    )
    .await
    .unwrap();
    (repo, backing, dir)
}

/// Crash-style reopen over the SAME backing path: bounded retry (Windows
/// releases the fjall file lock lazily after `drop`) on the UNRECOVERED
/// test-only constructor — no shutdown flush, no recovery — so the freshly
/// built interner sees only what was durably persisted and the tests must
/// lean on the WAL interner delta carried by the committed DML.
#[cfg(feature = "fjall")]
async fn reopen_users_unrecovered(backing: &Path) -> RepoInstance {
    let mut repo = None;
    for _attempt in 0..10 {
        match RepoInstance::from_factory_for_recovery_test(
            "default".into(),
            BoxRepoFactory::fjall_raw(backing.to_path_buf()),
            vec![TableConfig::new("users")],
        )
        .await
        {
            Ok(opened) => {
                repo = Some(opened);
                break;
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
        }
    }
    repo.expect("reopen must succeed within the retry bound")
}

/// Seed the three-fixture users ("name"/"age"/"status") on a disk-backed
/// table — the disk mirror of `setup_table_with_users`.
#[cfg(feature = "fjall")]
async fn seed_disk_users(table: &TableManager) {
    let users = vec![
        vec![
            ("name", QueryValue::Str("Alice".into())),
            ("age", QueryValue::Int(30)),
            ("status", QueryValue::Str("active".into())),
        ],
        vec![
            ("name", QueryValue::Str("Bob".into())),
            ("age", QueryValue::Int(25)),
            ("status", QueryValue::Str("active".into())),
        ],
        vec![
            ("name", QueryValue::Str("Carol".into())),
            ("age", QueryValue::Int(35)),
            ("status", QueryValue::Str("inactive".into())),
        ],
    ];
    let interner = table.interner().get().await.unwrap();
    for fields in &users {
        let mut map = new_map();
        for (k, v) in fields {
            map.insert(k.to_string(), v.clone());
        }
        let user_val = QueryValue::Map(map);
        let (inner_val, new_keys) = query_value_to_inner_tracked(&user_val, interner).unwrap();
        if !new_keys.is_empty() {
            table.interner().save_new_keys(&new_keys).await.unwrap();
        }
        table.insert(&inner_val).await.unwrap();
    }
}

/// Collect every live row as `(RecordId, InnerValue)` after a reopen.
#[cfg(feature = "fjall")]
async fn collect_rows(table: &TableManager) -> Vec<(RecordId, InnerValue)> {
    let mut rows = Vec::new();
    let stream = table.list_stream(64);
    futures::pin_mut!(stream);
    while let Some(batch) = stream.next().await {
        for (rid, record) in batch.unwrap() {
            rows.push((rid, record.into_inner().unwrap()));
        }
    }
    rows
}

/// This test verifies that the committed insert's WAL interner delta
/// recovers a crash-restarted interner: without the delta, a reopen (a
/// fresh `RepoInstance` over the same disk backing) would lose the keys
/// and fail to read back the data correctly.
#[cfg(feature = "fjall")]
#[tokio::test]
async fn test_interner_persisted_after_insert() {
    // Setup: disk-backed repo so the reopen below is a REAL restart over
    // the persisted image, not an in-memory handle swap.
    let (repo, backing, _dir) = disk_users_repo().await;
    let table = repo.get_table("users").await.unwrap();

    // Insert records with new field keys ("brand_new_field" never seen
    // before). The names are touched in memory only — nothing is persisted
    // before the DML runs.
    let (scope, ids) = touch_scope_memory_only(&table, &["brand_new_field"]).await;
    let op = write::insert("users")
        .row(doc().set("brand_new_field", "value1").unwrap())
        .row(doc().set("brand_new_field", "value2").unwrap())
        .build(scope.as_ref())
        .unwrap();
    let result = insert_via_tx(&repo, &table, &op, true).await.unwrap();
    assert_eq!(result.affected, 2);
    let rids: Vec<RecordId> = result
        .records
        .iter()
        .map(|r| r.id.expect("insert result must carry the record id"))
        .collect();
    // Guard the zip below: exactly TWO rows were inserted, each result
    // entry carries an id, and the ids are DISTINCT — otherwise the
    // zip would silently verify fewer rows than the write claimed.
    assert_eq!(
        result.records.len(),
        2,
        "insert must report exactly two rows"
    );
    assert_eq!(rids.len(), 2, "both insert results must carry a record id");
    assert_ne!(
        rids[0], rids[1],
        "the two inserted rows must have distinct record ids"
    );

    // Crash: drop WITHOUT any shutdown flush — durability comes solely
    // from the committed DML's WAL interner delta.
    drop(table);
    drop(repo);
    let repo = reopen_users_unrecovered(&backing).await;
    let table = repo.get_table("users").await.unwrap();

    let fresh = table.interner().get().await.unwrap();
    assert!(
        fresh.get_ind("brand_new_field").is_none(),
        "field must not exist before recovery (proves we rely on the WAL delta)"
    );
    let recovered = repo.recover_v2_inflight().await.unwrap();
    assert!(
        recovered >= 1,
        "expected >=1 replayed entry, got {recovered}"
    );

    let expected_id = ids
        .iter()
        .find(|(name, _)| name == "brand_new_field")
        .map(|(_, id)| *id)
        .unwrap();
    let key = fresh
        .get_ind("brand_new_field")
        .expect("brand_new_field must be recovered from the WAL interner delta");
    assert_eq!(
        key.id(),
        expected_id,
        "restarted interner must resolve brand_new_field to the original id"
    );

    // The committed rows must be physically present after the restart, with
    // the original field id mapping to the original values.
    for (rid, expected) in rids.iter().zip(["value1", "value2"]) {
        let row = table.get(*rid).await.unwrap();
        match row {
            InnerValue::Map(m) => assert_eq!(
                m.get(&key),
                Some(&InnerValue::Str(expected.into())),
                "row {rid:?} must survive the restart with its original value"
            ),
            other => panic!("expected map row, got {other:?}"),
        }
    }
}

/// Same test for execute_update: new set fields should be persisted.
#[cfg(feature = "fjall")]
#[tokio::test]
async fn test_interner_persisted_after_update() {
    let (repo, backing, _dir) = disk_users_repo().await;
    let table = repo.get_table("users").await.unwrap();
    seed_disk_users(&table).await;
    let refs = new_map();

    // Update with a brand new field key, touched in memory only — the
    // seeded users ("name"/"age"/"status") never interned it, and nothing
    // is persisted before the DML.
    let (scope, ids) = touch_scope_memory_only(&table, &["completely_new_key"]).await;
    let op = write::update("users")
        .scoped(scope)
        .set(doc().set("completely_new_key", 42_i64).unwrap())
        .build()
        .unwrap();
    let result = update_via_tx(&repo, &table, &op, &refs).await.unwrap();
    assert_eq!(result.affected, 3);

    // Crash: drop WITHOUT any shutdown flush.
    drop(table);
    drop(repo);
    let repo = reopen_users_unrecovered(&backing).await;
    let table = repo.get_table("users").await.unwrap();

    let fresh = table.interner().get().await.unwrap();
    assert!(
        fresh.get_ind("completely_new_key").is_none(),
        "field must not exist before recovery (proves we rely on the WAL delta)"
    );
    let recovered = repo.recover_v2_inflight().await.unwrap();
    assert!(
        recovered >= 1,
        "expected >=1 replayed entry, got {recovered}"
    );

    let expected_id = ids
        .iter()
        .find(|(name, _)| name == "completely_new_key")
        .map(|(_, id)| *id)
        .unwrap();
    let key = fresh
        .get_ind("completely_new_key")
        .expect("completely_new_key must be recovered from the WAL interner delta");
    assert_eq!(
        key.id(),
        expected_id,
        "restarted interner must resolve completely_new_key to the original id"
    );

    // Every seeded row must survive the restart with the updated value
    // under the ORIGINAL field id.
    let rows = collect_rows(&table).await;
    assert_eq!(rows.len(), 3, "all seeded rows must survive the restart");
    for (_, row) in &rows {
        match row {
            InnerValue::Map(m) => assert_eq!(
                m.get(&key),
                Some(&InnerValue::Int(42)),
                "updated field must survive the restart under its original id"
            ),
            other => panic!("expected map row, got {other:?}"),
        }
    }
}

/// Same test for execute_set: upsert should persist new keys.
#[cfg(feature = "fjall")]
#[tokio::test]
async fn test_interner_persisted_after_set() {
    let (repo, backing, _dir) = disk_users_repo().await;
    let table = repo.get_table("users").await.unwrap();

    let (scope, ids) =
        touch_scope_memory_only(&table, &["unique_field_xyz", "another_new_field"]).await;
    let op = write::upsert("users")
        .scoped(scope)
        .key(doc().set("unique_field_xyz", "val").unwrap())
        .value(
            doc()
                .set("unique_field_xyz", "val")
                .unwrap()
                .set("another_new_field", 99_i64)
                .unwrap(),
        )
        .build()
        .unwrap();
    let result = set_via_tx(&repo, &table, &op).await.unwrap();
    assert_eq!(result.affected, 1);

    // Crash: drop WITHOUT any shutdown flush. BOTH names must come back
    // from the WAL interner delta, at their original ids, and the row must
    // carry both values.
    drop(table);
    drop(repo);
    let repo = reopen_users_unrecovered(&backing).await;
    let table = repo.get_table("users").await.unwrap();

    let fresh = table.interner().get().await.unwrap();
    for (name, _) in &ids {
        assert!(
            fresh.get_ind(name).is_none(),
            "{name} must not exist before recovery (proves we rely on the WAL delta)"
        );
    }
    let recovered = repo.recover_v2_inflight().await.unwrap();
    assert!(
        recovered >= 1,
        "expected >=1 replayed entry, got {recovered}"
    );

    for (name, expected_id) in &ids {
        let key = fresh
            .get_ind(name)
            .unwrap_or_else(|| panic!("{name} must be recovered from the WAL interner delta"));
        assert_eq!(key.id(), *expected_id, "{name} must keep its original id");
    }
    let key_unique = fresh.get_ind("unique_field_xyz").unwrap();
    let key_new = fresh.get_ind("another_new_field").unwrap();
    let rows = collect_rows(&table).await;
    assert_eq!(rows.len(), 1, "the upserted row must survive the restart");
    match &rows[0].1 {
        InnerValue::Map(m) => {
            assert_eq!(
                m.get(&key_unique),
                Some(&InnerValue::Str("val".into())),
                "upserted key field must survive the restart"
            );
            assert_eq!(
                m.get(&key_new),
                Some(&InnerValue::Int(99)),
                "upserted value field must survive the restart"
            );
        }
        other => panic!("expected map row, got {other:?}"),
    }
}

/// RU8 acceptance 6: an interner-quota rejection must leave NO visible row
/// and NO WAL record. The quota manager is installed on an empty repo before
/// creating the table; the pre-touched name exhausts the cap, so the
/// dictionary touch the write pipeline needs for its next field is the one
/// that gets rejected.
#[tokio::test]
async fn rv_types_2eb39dfd_insert_quota_failure_no_row_no_wal() {
    // The constructor installs the quota manager before recovery, then this
    // admitted publication registers the fully initialized repo in the DB.
    let db = DbInstance::new();
    let instance = crate::repo::RepoInstance::from_factory_with_interner_quota_for_test(
        "default".to_string(),
        BoxRepoFactory::in_memory(),
        Vec::new(),
        InternerQuota {
            max_names: 1,
            max_bytes: 1_048_576,
        },
    )
    .await
    .unwrap();
    let permit = instance.write_domain().admit().await.unwrap();
    db.publish_repo_admitted(instance, &permit).unwrap();
    drop(permit);
    let repo = db.get_repo("default").unwrap();
    db.create_table_checked("default", "users").await.unwrap();
    let table = db.get_table("default", "users").await.unwrap();
    // Exhaust the cap before the insert runs.
    table
        .interner()
        .get()
        .await
        .unwrap()
        .touch_ind("occupied")
        .unwrap();

    let wal = repo.repo_wal().await.unwrap();
    let wal_len_before = wal.recover().await.unwrap().len();

    // Lowering the insert's row through the dictionary requires interning
    // `fresh_field`; the exhausted cap must refuse that touch before any op
    // is produced.
    let err = touch_id(&table, "fresh_field")
        .await
        .expect_err("intern over the interner quota must fail");
    assert!(
        matches!(
            err,
            shamir_types::core::interner::InternerError::QuotaExceeded { .. }
        ),
        "unexpected error: {err:?}"
    );

    // No WAL record for the failed implicit insert.
    assert_eq!(
        wal.recover().await.unwrap().len(),
        wal_len_before,
        "a quota-rejected implicit insert must append no WAL record"
    );

    // No visible row: the rejected touch consumed nothing.
    let stream = table.list_stream(64);
    futures::pin_mut!(stream);
    let mut count = 0usize;
    while let Some(batch) = stream.next().await {
        count += batch.unwrap().len();
    }
    assert_eq!(count, 0, "quota-rejected insert must leave no row");
}
