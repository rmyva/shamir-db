//! Recovery markers are written once per process by the commit path and once
//! per productive drain pass, not once per commit.

use shamir_types::types::value::InnerValue;

use super::super::drainer_tests::support::make_repo;
use crate::meta::recovery_marker::load_last_committed;
use crate::table::TableConfig;

#[tokio::test]
async fn many_commits_write_the_marker_once_until_the_drain_pass() {
    let repo = make_repo();
    repo.disable_background_drainer_for_test();
    repo.add_table_for_test(TableConfig::new("t"));
    let table = repo.get_table("t").await.unwrap();

    for n in 0..5i64 {
        let (mut tx, _guard) = repo
            .begin_tx(shamir_tx::IsolationLevel::Snapshot)
            .await
            .unwrap();
        table
            .insert_tx(&InnerValue::Int(n), Some(&mut tx))
            .await
            .unwrap();
        repo.commit_tx(tx).await.unwrap();
    }

    let drainer = repo.drainer();
    let info = repo.tx_info_store().await.unwrap();
    assert_eq!(drainer.marker_writes(), 1, "only the first commit writes");
    assert_eq!(load_last_committed(&info).await.unwrap(), Some(1));

    drainer.drain_all(&repo.core).await.unwrap();
    let durable = repo.tx_gate().await.unwrap().durable_watermark();
    assert_eq!(durable, 5);
    assert_eq!(drainer.marker_writes(), 2, "one write for the whole pass");
    assert_eq!(load_last_committed(&info).await.unwrap(), Some(durable));

    drainer.drain_all(&repo.core).await.unwrap();
    assert_eq!(drainer.marker_writes(), 2, "nothing new, nothing written");
}
