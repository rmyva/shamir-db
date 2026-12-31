//! #2836 — the status of an index operation of which nothing goes on: a refused
//! rename leaves none and can be sent again, a drop that has dropped nothing has
//! a final one.

use shamir_engine::table::ddl_op_log;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_types::batch::{BatchOp, BatchRequest};
use shamir_query_types::read::DdlOpState;
use shamir_types::types::record_id::RecordId;

use crate::engine::repo::repo_types::BoxRepoFactory;
use crate::engine::repo::RepoConfig;
use crate::engine::table::{TableConfig, TableManager};
use crate::ShamirDb;

async fn db_with_index() -> (ShamirDb, TableManager) {
    let shamir = ShamirDb::init_memory().await.unwrap();
    shamir.create_db("testdb").await.unwrap();
    let repo =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("items"));
    shamir.add_repo("testdb", repo).await.unwrap();
    let db = shamir.get_db("testdb").unwrap();
    let table = db.get_table("main", "items").await.unwrap();
    table.create_index("by_city", &["city"]).await.unwrap();
    (shamir, table)
}

fn request(op: BatchOp) -> BatchRequest {
    let mut batch = Batch::new();
    batch.op("op", op);
    batch.try_build().expect("batch request encoding")
}

fn rename(from: &str, to: &str, id: RecordId) -> BatchRequest {
    let op = ddl::rename_index("items", from, to).request_id(id);
    request(op.build())
}

fn drop_city(id: RecordId) -> BatchRequest {
    let op = ddl::drop_index("by_city", "items").request_id(id);
    request(op.hmac("test").build().expect("build op"))
}

async fn state(table: &TableManager, id: RecordId) -> Option<DdlOpState> {
    let status = ddl_op_log::read_op_status(&table.info_store_for_test(), &id).await;
    status.unwrap().map(|status| status.state)
}

async fn run_overlapping_drops(shamir: &ShamirDb, requests: &[BatchRequest; 2]) {
    let repo = shamir.get_db("testdb").unwrap().get_repo("main").unwrap();
    let contended = std::sync::Arc::new(tokio::sync::Notify::new());
    repo.write_domain()
        .install_contended_admission_for_test(std::sync::Arc::clone(&contended));
    let turn = repo.write_domain().admit().await.unwrap();

    let mut first = Box::pin(shamir.execute("testdb", &requests[0]));
    tokio::select! {
        biased;
        _ = contended.notified() => {},
        _ = &mut first => panic!("first DROP handler completed before reaching repo admission"),
    }
    let mut second = Box::pin(shamir.execute("testdb", &requests[1]));
    tokio::select! {
        biased;
        _ = contended.notified() => {},
        _ = &mut second => panic!("second DROP handler completed before reaching repo admission"),
    }

    drop(turn);
    let (first, second) = tokio::join!(first, second);
    first.unwrap();
    second.unwrap();
}

/// Red while the status was written before the rename was checked: it said "in
/// progress" for ever, and the same request was answered from it.
#[tokio::test]
async fn a_refused_rename_can_be_sent_again() {
    let (shamir, table) = db_with_index().await;
    table.create_index("taken", &["other"]).await.unwrap();

    let not_there = RecordId::new();
    let occupied = RecordId::new();
    for (request, id) in [
        (rename("absent", "found", not_there), not_there),
        (rename("by_city", "taken", occupied), occupied),
    ] {
        assert!(shamir.execute("testdb", &request).await.is_err());
        assert_eq!(state(&table, id).await, None);
    }

    table.create_index("absent", &["third"]).await.unwrap();
    assert!(table.drop_index("taken", None).await.unwrap());
    for (request, id, new_name) in [
        (rename("absent", "found", not_there), not_there, "found"),
        (rename("by_city", "taken", occupied), occupied, "taken"),
    ] {
        shamir.execute("testdb", &request).await.unwrap();
        let state = state(&table, id).await;
        assert!(
            matches!(state, Some(DdlOpState::Succeeded { .. })),
            "{state:?}"
        );
        assert!(table.index_exists(new_name).await);
    }
}

/// Nothing is to be done, and that is a success. Red while such a rename stayed
/// "in progress".
#[tokio::test]
async fn a_rename_to_the_same_name_has_a_final_status() {
    let (shamir, table) = db_with_index().await;
    let id = RecordId::new();
    let request = rename("by_city", "by_city", id);
    shamir.execute("testdb", &request).await.unwrap();
    let state = state(&table, id).await;
    assert!(
        matches!(state, Some(DdlOpState::Succeeded { .. })),
        "{state:?}"
    );
}

/// Both have found the index and wait for their turn; the second one has nothing
/// left to drop. Red while its status stayed "in progress".
#[tokio::test]
async fn a_drop_that_finds_nothing_left_has_a_final_status() {
    let (shamir, table) = db_with_index().await;
    let ids = [RecordId::new(), RecordId::new()];
    let requests = ids.map(drop_city);
    run_overlapping_drops(&shamir, &requests).await;

    let (mut succeeded, mut failed) = (0, 0);
    for id in ids {
        match state(&table, id).await {
            Some(DdlOpState::Succeeded { .. }) => succeeded += 1,
            Some(DdlOpState::Failed { .. }) => failed += 1,
            other => panic!("{other:?}"),
        }
    }
    assert_eq!((succeeded, failed), (1, 1));
}

/// Deterministically replay an overlapping DROP with the same request id.
#[tokio::test]
async fn overlapping_drop_with_same_request_id_replays_final_status() {
    let (shamir, table) = db_with_index().await;
    let id = RecordId::new();
    let requests = [drop_city(id), drop_city(id)];
    run_overlapping_drops(&shamir, &requests).await;

    assert!(matches!(
        state(&table, id).await,
        Some(DdlOpState::Succeeded { .. })
    ));
    assert!(!table.index_exists("by_city").await);
}

/// Duplicate RENAME requests with one id must replay after the first rename.
#[tokio::test]
async fn overlapping_rename_with_same_request_id_replays_final_status() {
    let (shamir, table) = db_with_index().await;
    let id = RecordId::new();
    let requests = [rename("by_city", "city", id), rename("by_city", "city", id)];
    let repo = shamir.get_db("testdb").unwrap().get_repo("main").unwrap();
    let contended = std::sync::Arc::new(tokio::sync::Notify::new());
    repo.write_domain()
        .install_contended_admission_for_test(std::sync::Arc::clone(&contended));
    let turn = repo.write_domain().admit().await.unwrap();
    let mut first = Box::pin(shamir.execute("testdb", &requests[0]));
    tokio::select! {
        biased;
        _ = contended.notified() => {},
        _ = &mut first => panic!("first RENAME handler completed before reaching repo admission"),
    }
    let mut second = Box::pin(shamir.execute("testdb", &requests[1]));
    tokio::select! {
        biased;
        _ = contended.notified() => {},
        _ = &mut second => panic!("second RENAME handler completed before reaching repo admission"),
    }
    drop(turn);
    let (first, second) = tokio::join!(first, second);
    first.unwrap();
    second.unwrap();

    assert!(matches!(
        state(&table, id).await,
        Some(DdlOpState::Succeeded { .. })
    ));
    assert!(!table.index_exists("by_city").await);
    assert!(table.index_exists("city").await);
}

/// A DROP that fails before mutation does not leave a status behind.
#[tokio::test]
async fn drop_of_missing_index_returns_error_without_status() {
    let (shamir, table) = db_with_index().await;
    let id = RecordId::new();
    let op = ddl::drop_index("missing", "items").request_id(id);
    let request = request(op.hmac("test").build().expect("build op"));

    assert!(shamir.execute("testdb", &request).await.is_err());
    assert_eq!(state(&table, id).await, None);
}
