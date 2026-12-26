//! Repositories open side by side at start.

use std::path::Path;
use std::time::Duration;

use shamir_types::types::record_id::RecordId;
use tokio::sync::mpsc::UnboundedReceiver;

use crate::engine::repo::{BoxRepoFactory, RepoFactory};
use crate::shamir_db::shamir_db::db::db_management::catalogue_repair::open::probe::OpenProbe;
use crate::wait_released::wait_released;

use super::super::support::{add_repository, has_row, open, try_open};

/// Three repositories of database `a`, closed again. Returns them in the
/// order of the catalogue, each with its rows; repository `r` lives in `a-r`.
async fn three_repositories(root: &Path, legacy: bool) -> Vec<(String, Vec<RecordId>)> {
    let db = open(root).await;
    db.create_db("a").await.unwrap();
    let mut added = Vec::new();
    for repo in ["r1", "r2", "r3"] {
        let ids = add_repository(&db, root, "a", repo, &format!("a-{repo}")).await;
        added.push((repo.to_string(), ids));
    }
    if legacy {
        // Old rows without the `on_disk` marker reach the backend instead of
        // the loss check, so the broken directory is refused by the store.
        for mut row in db.system_store().load_repositories().await.unwrap() {
            let crate::types::value::QueryValue::Map(fields) = &mut row else {
                panic!("the repository record is a map");
            };
            assert!(fields.shift_remove("on_disk").is_some());
            // The save merges with the stored row, so the old shape is
            // written as a fresh row: the catalogued one is removed first.
            let name = row["repo_name"].as_str().unwrap();
            db.system_store()
                .remove_repository("a", name)
                .await
                .unwrap();
            db.system_store().save_repository_meta(&row).await.unwrap();
            let rewritten = db
                .system_store()
                .load_repository_record("a", name)
                .await
                .unwrap()
                .unwrap();
            assert!(rewritten.get("on_disk").is_none());
        }
    }
    let rows = db.system_store().load_repositories().await.unwrap();
    let ordered = rows
        .iter()
        .map(|row| {
            let name = row["repo_name"].as_str().expect("repo_name");
            let (_, ids) = added.iter().find(|(repo, _)| repo == name).expect("added");
            (name.to_string(), ids.clone())
        })
        .collect();
    drop(db);
    wait_released(&root.join("system")).await;
    ordered
}

/// The next report; the bound only turns a start that stands still into a
/// failure.
async fn next(finished: &mut UnboundedReceiver<(String, bool)>) -> (String, bool) {
    tokio::time::timeout(Duration::from_secs(60), finished.recv())
        .await
        .expect("no other repository opened while one was held back")
        .expect("probe")
}

/// Red on the sequential loop: nothing after the held first row is opened.
#[tokio::test]
async fn a_held_repository_does_not_hold_back_the_others() {
    let dir = tempfile::tempdir().unwrap();
    let repos = three_repositories(dir.path(), false).await;
    let (probe, mut finished) = OpenProbe::install(dir.path(), &format!("a-{}", repos[0].0));

    let (opened, ()) = tokio::join!(try_open(dir.path(), false), async {
        let mut others = [next(&mut finished).await, next(&mut finished).await];
        others.sort();
        let mut expected = [
            (format!("a-{}", repos[1].0), true),
            (format!("a-{}", repos[2].0), true),
        ];
        expected.sort();
        assert_eq!(others, expected);
        probe.release();
    });

    let db = opened.expect("open");
    for (repo, ids) in &repos {
        assert!(has_row(&db, "a", repo, ids).await, "{repo}");
    }
}

/// Red on the sequential loop: the failed first row stops the start before the
/// others are tried. The second row fails sooner, and differently, so the
/// reported error shows that finishing order does not matter.
#[tokio::test]
async fn the_first_failed_row_is_reported_and_the_others_still_open() {
    let dir = tempfile::tempdir().unwrap();
    let repos = three_repositories(dir.path(), true).await;
    let [first, second, third] = [0, 1, 2].map(|row| format!("a-{}", repos[row].0));

    // Not a directory: the backend refuses it.
    let broken = dir.path().join(&first);
    std::fs::remove_dir_all(&broken).unwrap();
    std::fs::write(&broken, b"not a store").unwrap();
    let Err(refusal) = BoxRepoFactory::fjall_raw(broken).create().await else {
        panic!("a file is not a store");
    };
    let expected = refusal.to_string();
    // Designated as a seed image without a receipt: the boot gate refuses it.
    std::fs::write(dir.path().join(&second).join(".seed-install"), b"").unwrap();

    let (probe, mut finished) = OpenProbe::install(dir.path(), &first);
    let (opened, ()) = tokio::join!(try_open(dir.path(), false), async {
        let mut others = [next(&mut finished).await, next(&mut finished).await];
        others.sort();
        let mut wanted = [(second.clone(), false), (third.clone(), true)];
        wanted.sort();
        assert_eq!(others, wanted);
        probe.release();
    });

    let Err(error) = opened else {
        panic!("the start is refused");
    };
    assert_eq!(error.to_string(), expected);
}
