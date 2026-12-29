#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;

use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig, SeedInstallState, SeedTable};
use shamir_db::storage::types::{KvOp, RecordKey};
use shamir_db::{ShamirDb, SystemStoreConfig};
use shamir_query_builder::batch::Batch;
use shamir_query_builder::doc;
use shamir_query_builder::write::insert;
use shamir_types::codecs::interned::{inner_value_to_query_value, query_value_to_inner};
use shamir_types::types::record_id::RecordId;
use tokio::runtime::{Builder, Runtime};
use tokio_util::sync::CancellationToken;

use crate::format_stamp::{write_stamp, FormatStamp, CURRENT_FORMAT_EPOCH};
use crate::replication::error::ReplError;
use crate::replication::follower_loop::test_support::field_scope;
use crate::replication::follower_loop::{run_follower_loop, FollowerLoopConfig};
use crate::replication::in_process::InProcessReplSource;
use crate::replication_seed::codec::decode;
use crate::replication_seed::error::invalid;
use crate::replication_seed::exporter::export_open;
use crate::replication_seed::install;
use crate::replication_seed::install::installer::install_with;
use crate::replication_seed::install::staging::{destination, fresh, open_image};
use crate::replication_seed::{verify, Manifest};

// String-keyed record literal (the pre-interning shape `doc!` used to lower to).
fn doc_value(
    name: &str,
    value: impl Into<shamir_db::types::value::QueryValue>,
) -> shamir_db::types::value::QueryValue {
    let mut fields = shamir_db::types::common::new_map();
    fields.insert(name.to_string(), value.into());
    shamir_db::types::value::QueryValue::Map(fields)
}

#[test]
fn reserved_requested_seed_name_refuses_before_destination_probe() {
    // Without an entry guard, staging probes an existing seed target and artifact verification/exact __system__ rejection can mask the reserved-name refusal.
    let dir = tempfile::tempdir().unwrap();
    let missing_artifact = dir.path().join("missing-artifact");
    let data = dir.path().join("data");
    fs::create_dir_all(&data).unwrap();
    for (name, rule) in [
        ("users", "reserved by the server"),
        ("Users", "reserved by the server"),
        ("CON.txt", "Windows device name"),
        ("ending.", "dot or space"),
    ] {
        let target = destination(&data, name, "main");
        // Existing and absent paths both must refuse before find_complete probes either one.
        for exists in [false, true] {
            if exists {
                fs::create_dir_all(&target).unwrap();
            }
            let error = runtime()
                .block_on(install(
                    &data,
                    name,
                    "main",
                    &missing_artifact,
                    "not-a-digest",
                ))
                .expect_err("reserved requested database name must refuse first");
            assert!(matches!(
                &error,
                crate::replication_seed::SeedError::Database(shamir_db::DbError::Validation(_))
            ));
            assert!(error.to_string().contains(rule), "{name:?}: {error}");
            if !exists {
                assert!(!target.exists());
            }
            let _ = fs::remove_dir_all(&target);
        }
    }
    // Catches moving the reserved-name guard behind artifact verification or destination probing: a valid artifact reaches verification and the absent/existing destination branches on a non-reserved name.
    let valid_artifact = dir.path().join("valid-artifact");
    let valid_digest = runtime().block_on(artifact(&valid_artifact));
    let valid_name = "app";
    runtime()
        .block_on(install(
            &data,
            valid_name,
            "main",
            &valid_artifact,
            &valid_digest,
        ))
        .expect("valid name with absent destination passes the probe and installs");
    // A retry on the now-published valid seed reaches the existing-target completion probe.
    runtime()
        .block_on(install(
            &data,
            valid_name,
            "main",
            &valid_artifact,
            &valid_digest,
        ))
        .expect("valid completed destination is found through the existing-target probe");
}

fn runtime() -> Runtime {
    Builder::new_current_thread().enable_all().build().unwrap()
}

async fn artifact(root: &Path) -> String {
    exported_source(root).await.1
}

/// The source of an artifact, still serving, and the manifest digest.
async fn exported_source(root: &Path) -> (ShamirDb, String) {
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
    let hash = export_open(&source, "app", "main", root, 1024)
        .await
        .unwrap();
    (source, hash)
}

async fn artifact_with_source_id(root: &Path) -> (String, String, Vec<RecordId>) {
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
    let rows = [
        query_value_to_inner(
            &doc_value("name", "first"),
            table.interner_for_test().get().await.unwrap(),
        )
        .unwrap(),
        query_value_to_inner(
            &doc_value("name", "second"),
            table.interner_for_test().get().await.unwrap(),
        )
        .unwrap(),
    ];
    let ids = table.insert_many(&rows).await.unwrap();
    let hash = export_open(&source, "app", "main", root, 1024)
        .await
        .unwrap();
    let record = source
        .system_store()
        .load_table_record("app", "main", "rows")
        .await
        .unwrap()
        .unwrap();
    let id = record["store_id"].as_str().unwrap().to_owned();
    (hash, id, ids)
}

#[test]
fn imported_seed_ids_are_node_local_persisted_and_digest_is_logical() {
    let dir = tempfile::tempdir().unwrap();
    let seed = dir.path().join("artifact");
    let second = dir.path().join("artifact-after-recreation");
    let data = dir.path().join("data");
    let rt = runtime();
    let (hash, source_id, ids) = rt.block_on(artifact_with_source_id(&seed));
    let manifest: Manifest = decode(&fs::read(seed.join("manifest.mpack")).unwrap()).unwrap();
    assert_eq!(verify(&seed).unwrap(), hash);
    rt.block_on(install(&data, "app", "main", &seed, &hash))
        .unwrap();
    drop(rt);
    let rt = runtime();
    let after_hash = rt.block_on(async {
        let home = ShamirDb::init_seed(SystemStoreConfig::Fjall(data.join("shamir_db_meta.redb")))
            .await
            .unwrap();
        let record = home
            .system_store()
            .load_table_record("app", "main", "rows")
            .await
            .unwrap()
            .unwrap();
        let imported_id = record["store_id"].as_str().unwrap().to_owned();
        assert_ne!(source_id, imported_id);
        let repo = home.get_db("app").unwrap().get_repo("main").unwrap();
        let rows = repo.get_table("rows").await.unwrap();
        assert_eq!(rows.counter_for_test().get().await.unwrap(), 2);
        let values = rows.get_many(&ids).await.unwrap();
        assert_eq!(values.len(), 2);
        assert!(values.iter().all(Option::is_some));
        let interner = repo.repo_interner().await.unwrap();
        for (value, expected) in values.iter().zip(["first", "second"]) {
            let decoded =
                inner_value_to_query_value(value.as_ref().unwrap(), interner.get().await.unwrap())
                    .unwrap();
            assert_eq!(decoded, doc_value("name", expected));
        }
        home.rename_table("app", "main", "rows", "renamed")
            .await
            .unwrap();
        let renamed = home
            .system_store()
            .load_table_record("app", "main", "renamed")
            .await
            .unwrap()
            .unwrap();
        assert_ne!(renamed["store_id"].as_str(), Some(imported_id.as_str()));
        home.rename_table("app", "main", "renamed", "rows")
            .await
            .unwrap();
        let recreated = home
            .system_store()
            .load_table_record("app", "main", "rows")
            .await
            .unwrap()
            .unwrap();
        assert_ne!(recreated["store_id"].as_str(), Some(imported_id.as_str()));
        assert_ne!(recreated["store_id"].as_str(), Some(source_id.as_str()));
        export_open(&home, "app", "main", &second, 1024)
            .await
            .unwrap()
    });
    drop(rt);
    let after: Manifest = decode(&fs::read(second.join("manifest.mpack")).unwrap()).unwrap();
    assert_eq!(after.schema_sha256, manifest.schema_sha256);
    assert_eq!(
        after
            .tables
            .iter()
            .map(|table| table.name.as_str())
            .collect::<Vec<_>>(),
        manifest
            .tables
            .iter()
            .map(|table| table.name.as_str())
            .collect::<Vec<_>>(),
    );
    assert_eq!(verify(&second).unwrap(), after_hash);
}

#[test]
fn digest_mismatch_has_no_destination_mutation() {
    let dir = tempfile::tempdir().unwrap();
    let seed = dir.path().join("artifact");
    let data = dir.path().join("absent");
    let rt = runtime();
    rt.block_on(artifact(&seed));
    let error = rt
        .block_on(install(&data, "app", "main", &seed, &"0".repeat(64)))
        .unwrap_err();
    assert!(error.to_string().contains("digest mismatch"));
    assert!(!data.exists());
}

fn attempts(data: &Path) -> usize {
    fs::read_dir(data)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().contains("-attempt-"))
        .count()
}

// Runtime teardown is not power-loss simulation. Boundary 6 flushes one row
// before interruption, so the retry continues a genuinely partial cold image.
#[test]
fn every_publication_boundary_cold_retry_converges_without_row_replay() {
    for stop in 0..=6 {
        let dir = tempfile::tempdir().unwrap();
        let seed = dir.path().join("artifact");
        let data = dir.path().join("data");
        let rt = runtime();
        let hash = rt.block_on(artifact(&seed));
        let result = rt.block_on(install_with(&data, "app", "main", &seed, &hash, |at| {
            if at == stop {
                Err(invalid("injected interruption"))
            } else {
                Ok(())
            }
        }));
        assert!(result.is_err());
        drop(rt);
        let target = destination(&data, "app", "main");
        let attempts_before = attempts(&data);
        let rt = runtime();
        rt.block_on(async {
            if stop < 3 || stop == 6 {
                assert!(!target.exists());
                for entry in fs::read_dir(&data).unwrap().filter_map(Result::ok) {
                    if entry.file_name().to_string_lossy().contains("-attempt-") {
                        let image = open_image(&entry.path(), "main").await.unwrap();
                        if stop == 6 {
                            let info = image.tx_info_store().await.unwrap();
                            let configs = SeedTable::load_configs(&info).await.unwrap();
                            let permit = image.write_domain().admit().await.unwrap();
                            image
                                .add_table_admitted(
                                    configs
                                        .into_iter()
                                        .find(|config| config.name == "rows")
                                        .unwrap(),
                                    &permit,
                                )
                                .await
                                .unwrap();
                            drop(permit);
                            let table = image.get_table("rows").await.unwrap();
                            let history = table.mvcc_store_for_test().unwrap();
                            assert!(history.get_at(b"opaque", 1).await.unwrap().is_some());
                            assert!(history.get_at(b"second", 1).await.unwrap().is_none());
                            assert_eq!(image.replication_bookmark().await.unwrap(), 0);
                        }
                        assert!(SeedInstallState::require_complete(
                            &image.tx_info_store().await.unwrap(),
                            true,
                        )
                        .await
                        .is_err());
                    }
                }
            }
            install(&data, "app", "main", &seed, &hash).await.unwrap();
        });
        drop(rt);
        let attempts_after = attempts(&data);
        if stop == 0 {
            assert_eq!(attempts_before, 1);
            assert_eq!(attempts_after, 1, "an attempt without tables is preserved");
        } else if stop < 3 || stop == 6 {
            assert_eq!(attempts_before, 1);
            assert_eq!(attempts_after, 0, "the retry continues the same attempt");
        } else {
            assert_eq!(
                attempts_after, 0,
                "Complete retry publishes the original image"
            );
        }
        let rt = runtime();
        rt.block_on(async {
            let home =
                ShamirDb::init_seed(SystemStoreConfig::Fjall(data.join("shamir_db_meta.redb")))
                    .await
                    .unwrap();
            let repo = home.get_db("app").unwrap().get_repo("main").unwrap();
            let rows = repo.get_table("rows").await.unwrap();
            let empty = repo.get_table("empty").await.unwrap();
            assert_eq!(rows.counter_for_test().get().await.unwrap(), 2);
            assert_eq!(empty.counter_for_test().get().await.unwrap(), 0);
            let manager = repo.repo_interner().await.unwrap();
            assert!(manager.get().await.unwrap().get_ind("name").is_some());
            let history = rows.mvcc_store_for_test().unwrap();
            assert!(history.get_at(b"opaque", 1).await.unwrap().is_some());
            assert!(history.get_at(b"second", 1).await.unwrap().is_some());
            assert_eq!(
                repo.read_changelog_from(1, 8).await.unwrap().gap_at,
                Some(1)
            );
            let gate = repo.tx_gate().await.unwrap();
            assert_eq!(gate.assign_next_version_guarded().version(), 2);
        });
        drop(rt);
        let rt = runtime();
        rt.block_on(install(&data, "app", "main", &seed, &hash))
            .unwrap();
        drop(rt);
    }
}

#[test]
fn maintenance_owner_is_held_across_publication() {
    let dir = tempfile::tempdir().unwrap();
    let seed = dir.path().join("artifact");
    let data = dir.path().join("data");
    let rt = runtime();
    let hash = rt.block_on(artifact(&seed));
    rt.block_on(install_with(&data, "app", "main", &seed, &hash, |_| {
        assert!(crate::maintenance_lock::acquire(&data).is_err());
        Ok(())
    }))
    .unwrap();
    drop(rt);
    let owner = crate::maintenance_lock::acquire(&data).unwrap();
    drop(owner);
}

#[test]
fn seed_install_refuses_newer_stamp_without_destination_mutation() {
    let dir = tempfile::tempdir().unwrap();
    let seed = dir.path().join("artifact");
    let data = dir.path().join("data");
    let rt = runtime();
    let hash = rt.block_on(artifact(&seed));
    fs::create_dir_all(&data).expect("create data dir");
    fs::write(data.join("payload.bin"), b"keep unchanged").expect("seed payload");
    write_stamp(
        &data,
        &FormatStamp::with_epoch(CURRENT_FORMAT_EPOCH + 1, "future-test", 0),
    )
    .expect("write newer stamp");
    let before_entries = fs::read_dir(&data)
        .expect("list destination before install")
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name != ".shamir.lock")
        .collect::<std::collections::BTreeSet<_>>();
    let before_payload = fs::read(data.join("payload.bin")).expect("payload bytes before install");
    let before_stamp = fs::read(data.join(crate::format_stamp::STAMP_FILE_NAME))
        .expect("stamp bytes before install");

    let error = rt
        .block_on(install(&data, "app", "main", &seed, &hash))
        .expect_err("newer data epoch must refuse seed install");

    assert!(
        error
            .to_string()
            .contains(&format!("format epoch {}", CURRENT_FORMAT_EPOCH + 1)),
        "{error}"
    );
    let after_entries = fs::read_dir(&data)
        .expect("list destination after refusal")
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name != ".shamir.lock")
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(after_entries, before_entries, "listing unchanged");
    assert_eq!(
        fs::read(data.join("payload.bin")).expect("payload bytes after refusal"),
        before_payload
    );
    assert_eq!(
        fs::read(data.join(crate::format_stamp::STAMP_FILE_NAME))
            .expect("stamp bytes after refusal"),
        before_stamp
    );
}

#[test]
fn seed_install_refuses_ascii_case_duplicate_catalogue_name() {
    let dir = tempfile::tempdir().unwrap();
    let seed = dir.path().join("artifact");
    let data = dir.path().join("data");
    let rt = runtime();
    let hash = rt.block_on(artifact(&seed));
    rt.block_on(async {
        fs::create_dir_all(&data).unwrap();
        let home = ShamirDb::init_seed(SystemStoreConfig::Fjall(data.join("shamir_db_meta.redb")))
            .await
            .unwrap();
        let record = doc_value("name", "APP");
        home.system_store()
            .save_database("APP", &record, &shamir_db::access::ResourceMeta::default())
            .await
            .unwrap();
        drop(home);
    });
    let error = rt
        .block_on(install(&data, "app", "main", &seed, &hash))
        .expect_err("seed install must reject a case-insensitive catalogue collision");
    assert!(matches!(
        &error,
        crate::replication_seed::SeedError::Database(shamir_db::DbError::Validation(_))
    ));
    assert!(error.to_string().contains("ignoring ASCII case"), "{error}");
}

#[test]
fn ordinary_destination_and_different_completed_artifact_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let seed = dir.path().join("artifact");
    let other = dir.path().join("other");
    let data = dir.path().join("data");
    let rt = runtime();
    let hash = rt.block_on(artifact(&seed));
    let other_hash = rt.block_on(artifact(&other));
    rt.block_on(install(&data, "app", "main", &seed, &hash))
        .unwrap();
    drop(rt);
    let rt = runtime();
    assert!(rt
        .block_on(install(&data, "app", "main", &other, &other_hash))
        .is_err());
    drop(rt);
    let ordinary = dir.path().join("ordinary");
    fs::create_dir(&ordinary).unwrap();
    fs::create_dir(destination(&ordinary, "app", "main")).unwrap();
    let rt = runtime();
    assert!(rt
        .block_on(install(&ordinary, "app", "main", &seed, &hash))
        .is_err());
}

/// Install `seed`, stopping after its first row, and return the attempt left.
fn interrupted(data: &Path, seed: &Path, hash: &str) -> std::path::PathBuf {
    let rt = runtime();
    rt.block_on(install_with(data, "app", "main", seed, hash, |at| {
        if at == 6 {
            Err(invalid("injected interruption"))
        } else {
            Ok(())
        }
    }))
    .unwrap_err();
    drop(rt);
    fs::read_dir(data)
        .unwrap()
        .filter_map(Result::ok)
        .find(|entry| entry.file_name().to_string_lossy().contains("-attempt-"))
        .expect("interrupted attempt")
        .path()
}

#[test]
fn resumed_install_rewrites_a_row_that_does_not_read_back_identical() {
    let dir = tempfile::tempdir().unwrap();
    let seed = dir.path().join("artifact");
    let data = dir.path().join("data");
    let hash = runtime().block_on(artifact(&seed));
    let attempt = interrupted(&data, &seed, &hash);

    let rt = runtime();
    rt.block_on(async {
        let image = open_image(&attempt, "main").await.unwrap();
        let info = image.tx_info_store().await.unwrap();
        let permit = image.write_domain().admit().await.unwrap();
        for config in SeedTable::load_configs(&info).await.unwrap() {
            image.add_table_admitted(config, &permit).await.unwrap();
        }
        drop(permit);
        let table = image.get_table("rows").await.unwrap();
        table
            .mvcc_store_for_test()
            .unwrap()
            .write_committed_to_history(
                &[KvOp::Set(
                    RecordKey::from_slice(b"opaque"),
                    b"altered".to_vec().into(),
                )],
                1,
            )
            .await
            .unwrap();
        image.flush_all_history().await.unwrap();
    });
    drop(rt);

    let rt = runtime();
    rt.block_on(install(&data, "app", "main", &seed, &hash))
        .unwrap();
    drop(rt);
    assert_eq!(
        attempts(&data),
        0,
        "the altered attempt is the one published"
    );
    runtime().block_on(async {
        let home = ShamirDb::init_seed(SystemStoreConfig::Fjall(data.join("shamir_db_meta.redb")))
            .await
            .unwrap();
        let repo = home.get_db("app").unwrap().get_repo("main").unwrap();
        let rows = repo.get_table("rows").await.unwrap();
        let history = rows.mvcc_store_for_test().unwrap();
        // The artifact gives both keys the same record.
        assert_eq!(
            history.get_at(b"opaque", 1).await.unwrap(),
            history.get_at(b"second", 1).await.unwrap(),
        );
    });
}

#[test]
fn a_re_exported_source_starts_a_clean_install() {
    let dir = tempfile::tempdir().unwrap();
    let seed = dir.path().join("artifact");
    let again = dir.path().join("re-exported");
    let data = dir.path().join("data");
    let hash = runtime().block_on(artifact(&seed));
    let other = runtime().block_on(artifact(&again));
    interrupted(&data, &seed, &hash);

    let receipt = runtime()
        .block_on(install(&data, "app", "main", &again, &other))
        .unwrap();
    assert_eq!(receipt.artifact_digest, other);
    assert!(destination(&data, "app", "main").exists());
    assert_eq!(attempts(&data), 1, "the other seed's attempt is left alone");
}

#[test]
fn an_install_stage_can_be_entered_by_its_owner_only() {
    let dir = tempfile::tempdir().unwrap();

    let stage = fresh(&destination(dir.path(), "app", "main")).unwrap();

    let mode = fs::metadata(&stage).unwrap().permissions().mode();
    assert_eq!(mode & 0o077, 0, "{mode:o}");
}

/// `rows` dropped and created again under its name, holding one new row.
async fn replace_rows(source: &ShamirDb) {
    source.drop_table("app", "main", "rows").await.unwrap();
    source
        .add_table("app", "main", "rows", false)
        .await
        .unwrap();
    let (resolver, scope) = field_scope(source, "app", "main", &["name"]).await;
    let mut batch = Batch::new();
    batch.id(1);
    batch.transactional();
    batch.scopes([scope]);
    batch
        .try_insert(
            "put",
            insert("rows").row(doc! { "name" => "other table" }),
            resolver.as_ref(),
        )
        .unwrap();
    source.execute("app", &batch.build()).await.unwrap();
}

// The artifact names each table's incarnation, so a table replaced between the
// export and the first pull stops the replica, also after a resumed install.
#[test]
fn a_table_replaced_before_the_first_pull_stops_the_installed_replica() {
    for resumed in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let seed = dir.path().join("artifact");
        let data = dir.path().join("data");
        // Multi-thread: the source keeps running while the install has its own.
        let serving = Builder::new_multi_thread().enable_all().build().unwrap();
        let (source, hash) = serving.block_on(exported_source(&seed));
        if resumed {
            interrupted(&data, &seed, &hash);
        }
        let rt = runtime();
        rt.block_on(install(&data, "app", "main", &seed, &hash))
            .unwrap();
        drop(rt);
        serving.block_on(async {
            replace_rows(&source).await;
            let follower =
                ShamirDb::init_seed(SystemStoreConfig::Fjall(data.join("shamir_db_meta.redb")))
                    .await
                    .unwrap();
            let error = run_follower_loop(
                Arc::new(follower.clone()),
                Arc::new(InProcessReplSource::new(source.clone())),
                FollowerLoopConfig::new("probe", "app", "main")
                    .with_poll_wait_ms(500)
                    .with_max_iterations(20),
                CancellationToken::new(),
            )
            .await
            .expect_err("the replaced table must not be applied");
            assert!(
                matches!(&error, ReplError::TableReplaced { table, .. } if table == "rows"),
                "resumed={resumed}: {error}"
            );
            let repo = follower.get_db("app").unwrap().get_repo("main").unwrap();
            let rows = repo.get_table("rows").await.unwrap();
            assert_eq!(rows.counter_for_test().get().await.unwrap(), 2);
        });
    }
}
