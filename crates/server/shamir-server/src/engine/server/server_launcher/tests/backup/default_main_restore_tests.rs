//! Public online-restore acceptance for the launcher's exact reserved route.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;
use sha2::{Digest, Sha256};

use shamir_db::{ShamirDb, SystemStoreConfig};
use shamir_private_dir::create_private_dir;
use tokio::sync::mpsc;
use tokio::time::timeout;

use crate::boot::config::diagnostics::backup_online::schedule::runner::spawn_for_test;
use crate::server::{BootstrapMode, ServerLauncher};

use super::support::scheduled_config;

const WAIT: Duration = Duration::from_secs(180);

#[test]
fn launcher_default_main_online_snapshot_restores_through_public_route() {
    super::support::on_big_stack(|| async {
        timeout(Duration::from_secs(300), run_restore())
            .await
            .expect("public online restore acceptance timed out");
    });
}

async fn run_restore() {
    let temp = tempfile::tempdir().expect("test root");
    let data_dir = temp.path().join("data");
    let backup_dest = temp.path().join("backups");
    create_private_dir(&data_dir).expect("data directory");
    create_private_dir(&backup_dest).expect("backup destination");

    let (snapshot_tx, mut snapshot_rx) = mpsc::unbounded_channel::<PathBuf>();
    let (outcome_tx, mut outcome_rx) = mpsc::unbounded_channel::<bool>();
    let handle = ServerLauncher::new(scheduled_config(&data_dir, &backup_dest, "1h", true, 2))
        .with_bootstrap(BootstrapMode::Skip)
        .launch_with_backup_test(move |resolved, registry, owner, shutdown| {
            registry.arm_post_run_callback_for_shutdown_test(move |snapshot| {
                let _ = snapshot_tx.send(snapshot.to_path_buf());
                None
            });
            let scheduler_shutdown = shutdown.child_token();
            let stop = scheduler_shutdown.clone();
            spawn_for_test(
                resolved,
                registry,
                owner,
                scheduler_shutdown,
                Duration::from_millis(40),
                move |ok| {
                    if ok {
                        stop.cancel();
                    }
                    let _ = outcome_tx.send(ok);
                },
                || {},
            )
        })
        .await
        .expect("launch server with default/main store");

    let snapshot = timeout(WAIT, snapshot_rx.recv())
        .await
        .expect("backup snapshot was not published in time")
        .expect("backup worker stopped before publishing a snapshot");
    assert_eq!(
        timeout(WAIT, outcome_rx.recv())
            .await
            .expect("backup outcome timed out"),
        Some(true),
        "scheduled online backup must succeed"
    );
    let report = timeout(WAIT, handle.shutdown())
        .await
        .expect("server shutdown must finish");
    assert!(
        report.is_clean(),
        "server must stop cleanly before restore: {report:?}"
    );
    // Restore over the stopped data directory: the system-store catalogue
    // resolves repository locations relative to its data-directory base.
    // Restoring to a sibling can pass the public route but reopen against the
    // wrong base, hiding a broken default/main restore (the guard caught here).
    let restored = crate::restore::restore(&snapshot, &data_dir, false)
        .expect("public online restore must accept the launcher-produced default/main route");
    assert!(
        restored.files_restored > 0,
        "restore must publish snapshot files"
    );

    timeout(WAIT, async {
        let restored_db = ShamirDb::init(SystemStoreConfig::Fjall(
            data_dir.join("shamir_db_meta.redb"),
        ))
        .await
        .expect("restored system store must open");
        let default = restored_db
            .get_db("default")
            .expect("restored default database");
        assert!(
            default.has_repo("main"),
            "restored default database must have main repo"
        );
        restored_db
            .flush_all()
            .await
            .expect("flush restored stores");
        drop(default);
        drop(restored_db);
    })
    .await
    .expect("restored catalogue open/flush timed out");

    // A consistent but changed tuple used to evade the route tuple guard.
    assert_public_route_refusal(
        &snapshot,
        &backup_dest,
        "wrong_tuple",
        "other/main",
        "shamir_db_default_main.redb",
    );
    // The first-component reserved-name guard used to miss descendants.
    assert_public_route_refusal(
        &snapshot,
        &backup_dest,
        "route_descendant",
        "default/main",
        "shamir_db_default_main.redb",
    );
    // Case-folded aliases of the protected default/main route used to pass
    // the old case-sensitive reserved-component check.
    assert_public_route_refusal(
        &snapshot,
        &backup_dest,
        "case_alias",
        "default/main",
        "Shamir_Db_Default_Main.Redb",
    );
}

fn assert_public_route_refusal(
    snapshot: &Path,
    parent: &Path,
    name: &str,
    expected_repo: &str,
    reason_part: &str,
) {
    const STORE: &str = "shamir_db_default_main.redb";
    const WAL: &str = "shamir_db_default_main.redb.shamirwal";
    let snapshot_copy = parent.join(format!("{name}_snapshot"));
    copy_tree(snapshot, &snapshot_copy);
    let manifest_path = snapshot_copy.join("manifest.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
    match name {
        // This mutant changes both tuple claims together while retaining the exact store/WAL paths.
        "wrong_tuple" => {
            let consistency = manifest["consistency"]["per_repo"]
                .as_object_mut()
                .expect("per_repo map");
            let point = consistency
                .remove("default/main")
                .expect("default/main route");
            consistency.insert("other/main".into(), point);
            manifest["wal"]["dirs"]
                .as_array_mut()
                .expect("WAL dirs")
                .iter_mut()
                .find(|entry| entry["repo"] == "default/main")
                .expect("matching WAL route")["repo"] = Value::String("other/main".into());
        }
        // This mutant changes only case and physically mirrors every path so v2 verification still succeeds.
        "case_alias" => {
            let store = "Shamir_Db_Default_Main.Redb";
            let wal = "Shamir_Db_Default_Main.Redb.shamirwal";
            manifest["consistency"]["per_repo"]["default/main"]["store_dir"] =
                Value::String(store.into());
            let entry = manifest["wal"]["dirs"]
                .as_array_mut()
                .expect("WAL dirs")
                .iter_mut()
                .find(|entry| entry["repo"] == "default/main")
                .expect("matching WAL route");
            entry["dir"] = Value::String(wal.into());
            // The segment paths name the WAL directory too: the verifier compares
            // them with the directory spelling (`NonCanonicalWalName`).
            for segment in entry["segments"].as_array_mut().expect("WAL segments") {
                for key in ["file", "sidecar"] {
                    if let Some(path) = segment[key].as_str() {
                        segment[key] = Value::String(path.replacen(WAL, wal, 1));
                    }
                }
            }
            rewrite_file_prefixes(&mut manifest, STORE, store);
            rewrite_file_prefixes(&mut manifest, WAL, wal);
            rename_through_temp(&snapshot_copy.join(STORE), &snapshot_copy.join(store));
            rename_through_temp(&snapshot_copy.join(WAL), &snapshot_copy.join(wal));
        }
        // This mutant hides the store and WAL below the protected root component while preserving bytes.
        "route_descendant" => {
            let store = format!("{STORE}/nested");
            let wal = format!("{STORE}/nested.shamirwal");
            manifest["consistency"]["per_repo"]["default/main"]["store_dir"] =
                Value::String(store.clone());
            let entry = manifest["wal"]["dirs"]
                .as_array_mut()
                .expect("WAL dirs")
                .iter_mut()
                .find(|entry| entry["repo"] == "default/main")
                .expect("matching WAL route");
            entry["dir"] = Value::String(wal.clone());
            for field in ["segments"] {
                for segment in entry[field].as_array_mut().expect("WAL segments") {
                    for key in ["file", "sidecar"] {
                        if let Some(path) = segment[key].as_str() {
                            segment[key] = Value::String(path.replacen(WAL, &wal, 1));
                        }
                    }
                }
            }
            rewrite_file_prefixes(&mut manifest, STORE, &store);
            rewrite_file_prefixes(&mut manifest, WAL, &wal);
            let store_temp = snapshot_copy.join(".store-route-temp");
            fs::rename(snapshot_copy.join(STORE), &store_temp).unwrap();
            let parent_dir = snapshot_copy.join(STORE);
            fs::create_dir_all(&parent_dir).unwrap();
            fs::rename(store_temp, parent_dir.join("nested")).unwrap();
            fs::rename(snapshot_copy.join(WAL), parent_dir.join("nested.shamirwal")).unwrap();
        }
        _ => unreachable!(),
    }
    fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();
    let target = parent.join(format!("{name}_target"));
    fs::create_dir(&target).unwrap();
    fs::write(target.join("sentinel"), b"keep-me").unwrap();
    let before = target_tree_hash(&target);
    let error = crate::restore::restore(&snapshot_copy, &target, false)
        .expect_err("invalid reserved route must refuse through public restore");
    match error {
        crate::restore::RestoreError::Consistency { repo, reason } => {
            assert_eq!(
                repo, expected_repo,
                "route refusal must name the expected tuple"
            );
            assert!(
                reason.contains(reason_part),
                "unexpected consistency reason: {reason}"
            );
        }
        other => panic!("expected route-preparation Consistency refusal, got {other:?}"),
    }
    assert_eq!(
        target_tree_hash(&target),
        before,
        "refusal must leave target tree unchanged"
    );
}

fn rewrite_file_prefixes(manifest: &mut Value, old: &str, new: &str) {
    for file in manifest["files"].as_array_mut().expect("manifest files") {
        if let Some(path) = file["path"].as_str() {
            if path == old || path.starts_with(&format!("{old}/")) {
                file["path"] = Value::String(format!("{new}{}", &path[old.len()..]));
            }
        }
    }
}

fn rename_through_temp(source: &Path, destination: &Path) {
    let temp = source.with_file_name(".route-rename-temp");
    fs::rename(source, &temp).unwrap();
    fs::rename(temp, destination).unwrap();
}

fn copy_tree(source: &Path, destination: &Path) {
    fs::create_dir_all(destination).unwrap();
    for entry in fs::read_dir(source).unwrap() {
        let entry = entry.unwrap();
        let target = destination.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn target_tree_hash(root: &Path) -> Vec<(String, bool, String)> {
    fn visit(root: &Path, dir: &Path, out: &mut Vec<(String, bool, String)>) {
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let relative = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            let is_dir = entry.file_type().unwrap().is_dir();
            let digest = if is_dir {
                String::new()
            } else {
                hex::encode(Sha256::digest(fs::read(&path).unwrap()))
            };
            out.push((relative, is_dir, digest));
            if is_dir {
                visit(root, &path, out);
            }
        }
    }
    let mut entries = Vec::new();
    visit(root, root, &mut entries);
    entries.sort();
    entries
}
