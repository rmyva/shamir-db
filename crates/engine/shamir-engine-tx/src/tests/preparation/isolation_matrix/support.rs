//! Shared fixtures for the isolation-matrix anomaly schedules.
//!
//! Every commit invocation and every stream collection in this module's
//! tests goes through the bounded helpers below, so a schedule regression
//! fails the test instead of hanging CI.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;

use shamir_storage::storage_in_memory::InMemoryRepo;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

use crate::repo::repo_instance::RepoInstance;
use crate::repo::repo_types::BoxRepo;
use crate::table::record_cow::RecordCow;

/// Whole-schedule bound, in the style of the neighboring pessimistic tests.
pub const SCHEDULE_TIMEOUT: Duration = Duration::from_secs(5);

pub fn make_repo() -> Arc<RepoInstance> {
    let repo = Arc::new(InMemoryRepo::new());
    Arc::new(RepoInstance::new(
        "test".into(),
        BoxRepo::InMemory(repo),
        Vec::new(),
    ))
}

/// Bounded future: every commit / schedule step that could regress into a
/// hang is awaited inside the same schedule timeout.
pub async fn bounded<T>(what: &'static str, fut: impl Future<Output = T>) -> T {
    tokio::time::timeout(SCHEDULE_TIMEOUT, fut)
        .await
        .unwrap_or_else(|_| panic!("{what} hung — schedule regression"))
}

/// Bounded stream collection: every new test's stream is drained inside the
/// same schedule timeout as its commits, so a regression fails instead of
/// hanging CI.
pub async fn collect_stream_bounded<S>(stream: S) -> Vec<(RecordId, InnerValue)>
where
    S: futures::Stream<Item = shamir_storage::error::DbResult<Vec<(RecordId, RecordCow)>>>,
{
    futures::pin_mut!(stream);
    let drain = async {
        let mut out = Vec::new();
        while let Some(batch) = stream.next().await {
            for (rid, cow) in batch.unwrap() {
                out.push((rid, cow.into_inner().unwrap()));
            }
        }
        out
    };
    tokio::time::timeout(SCHEDULE_TIMEOUT, drain)
        .await
        .expect("stream collection hung — schedule regression")
}
