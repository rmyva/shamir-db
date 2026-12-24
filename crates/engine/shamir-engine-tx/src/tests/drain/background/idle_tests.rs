//! An idle repository's drain backs off and leaves with the repository.

use std::sync::Arc;
use std::time::Duration;

use shamir_types::types::value::InnerValue;

use super::super::drainer_tests::support::make_repo;
use crate::table::TableConfig;

#[tokio::test(start_paused = true)]
async fn idle_repository_backs_off_and_exits_on_drop() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("t"));
    let table = repo.get_table("t").await.unwrap();
    let (mut tx, guard) = repo
        .begin_tx(shamir_tx::IsolationLevel::Snapshot)
        .await
        .unwrap();
    table
        .insert_tx(&InnerValue::Int(1), Some(&mut tx))
        .await
        .unwrap();
    repo.commit_tx(tx).await.unwrap();
    drop(guard);

    let drainer = repo.drainer();
    tokio::time::sleep(Duration::from_secs(60)).await;
    let settled = drainer.background_passes();
    tokio::time::sleep(Duration::from_secs(60)).await;
    let idle = drainer.background_passes() - settled;
    // A fixed 50 ms tick makes 1200 passes a minute.
    assert!(idle <= 7, "an idle minute made {idle} drain passes");

    let weak = Arc::downgrade(&drainer);
    drop(drainer);
    drop(table);
    drop(repo);
    // No time passes while yielding: only the drop itself can wake the task.
    for _ in 0..1_000 {
        if weak.upgrade().is_none() {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert!(
        weak.upgrade().is_none(),
        "the drain task outlived its repository"
    );
}
