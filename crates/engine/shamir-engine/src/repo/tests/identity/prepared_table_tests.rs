//! A table added with a preparation is reachable only once prepared, and a
//! failed or cancelled preparation leaves the name free.

use crate::repo::repo_instance::RepoInstance;
use crate::repo::repo_types::BoxRepo;
use crate::table::TableConfig;
use shamir_storage::error::DbError;
use shamir_storage::storage_in_memory::InMemoryRepo;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Notify;
use tokio::time::timeout;

const DEADLINE: Duration = Duration::from_secs(120);

fn empty_repo() -> RepoInstance {
    RepoInstance::new(
        "prepared".into(),
        BoxRepo::InMemory(Arc::new(InMemoryRepo::new())),
        vec![],
    )
}

async fn add(repo: &RepoInstance, outcome: Result<(), DbError>) -> Result<(), DbError> {
    let permit = repo.write_domain().admit().await.unwrap();
    repo.add_table_prepared_admitted(TableConfig::new("orders"), &permit, move |_| async move {
        outcome
    })
    .await
}

/// Starts an addition whose preparation never returns by itself.
async fn paused_add(
    repo: &RepoInstance,
    resume: &Arc<Notify>,
) -> tokio::task::JoinHandle<Result<(), DbError>> {
    let entered = Arc::new(Notify::new());
    let worker = {
        let repo = repo.clone();
        let entered = Arc::clone(&entered);
        let resume = Arc::clone(resume);
        tokio::spawn(async move {
            let permit = repo.write_domain().admit().await.unwrap();
            repo.add_table_prepared_admitted(
                TableConfig::new("orders"),
                &permit,
                move |_| async move {
                    entered.notify_one();
                    resume.notified().await;
                    Ok(())
                },
            )
            .await
        })
    };
    timeout(DEADLINE, entered.notified()).await.unwrap();
    worker
}

#[tokio::test]
async fn lookup_waits_for_the_preparation() {
    let repo = empty_repo();
    let resume = Arc::new(Notify::new());
    let worker = paused_add(&repo, &resume).await;

    let mut lookup = Box::pin(repo.get_table("orders"));
    assert!(futures::poll!(lookup.as_mut()).is_pending());
    resume.notify_one();
    timeout(DEADLINE, worker).await.unwrap().unwrap().unwrap();
    timeout(DEADLINE, lookup).await.unwrap().unwrap();
}

#[tokio::test]
async fn failed_or_cancelled_preparation_leaves_the_name_free() {
    let repo = empty_repo();
    add(&repo, Err(DbError::Validation("refused".into())))
        .await
        .expect_err("the preparation failed");
    assert!(!repo.has_table("orders"));

    let worker = paused_add(&repo, &Arc::new(Notify::new())).await;
    worker.abort();
    let outcome = timeout(DEADLINE, worker).await.unwrap();
    assert!(matches!(outcome, Err(error) if error.is_cancelled()));
    assert!(!repo.has_table("orders"));

    add(&repo, Ok(())).await.expect("no leftover registration");
    repo.get_table("orders").await.expect("the table opens");
}
