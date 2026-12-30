//! One planned read of the server itself, and how its pages are collected.

use std::future::Future;

use serde_json::Value;
use shamir_query_types::admin::observe::{ReadAuditReq, ReadLogReq, ServerMetricsReq};

use super::{audit, log, metrics};
use crate::shell::commands::manage::{Guard, Plan, Refusal, Work};
use crate::shell::connect::SessionClient;
use crate::shell::output::ShellError;

/// Most requests of one command: a filter may leave a whole page empty.
const MAX_PAGES: usize = 10;

pub(in crate::shell) enum ObserveWork {
    Log(ReadLogReq),
    /// The lines written while the command waits, `seconds` long.
    Follow {
        request: ReadLogReq,
        seconds: u32,
    },
    Audit(ReadAuditReq),
    Metrics(ServerMetricsReq),
}

impl ObserveWork {
    /// cancel-safe: yes, it changes nothing; the server keeps the audit event
    /// of an audit read.
    pub(in crate::shell) async fn run(
        self,
        client: &SessionClient,
        db: &str,
    ) -> Result<Value, ShellError> {
        match self {
            Self::Log(request) => log::read(client, db, request).await,
            Self::Follow { request, seconds } => log::follow(client, db, request, seconds).await,
            Self::Audit(request) => audit::read(client, db, request).await,
            Self::Metrics(request) => metrics::read(client, db, request).await,
        }
    }
}

/// `limit` of 0 is refused here, as the server does.
pub(super) fn plan(
    id: &'static str,
    op: &'static str,
    limit: Option<u32>,
    work: ObserveWork,
) -> Result<Plan, Refusal> {
    if limit == Some(0) {
        return Err(ShellError::Usage.into());
    }
    Ok(Plan {
        id,
        op,
        guard: Guard::Read,
        needs_db: true,
        work: Work::Observe(Box::new(work)),
    })
}

/// One page as [`collect`] sees it.
pub(super) struct Page<T> {
    pub(super) records: Vec<T>,
    pub(super) continuation: Option<String>,
}

/// Read on until `wanted` records are there, the source has no more, or
/// [`MAX_PAGES`] requests were made. The continuation of the last page says
/// where another command goes on. `fetch` gets the number of records that are
/// still wanted and the continuation.
pub(super) async fn collect<T, F, Fut>(
    wanted: u32,
    after: Option<String>,
    mut fetch: F,
) -> Result<Page<T>, ShellError>
where
    F: FnMut(u32, Option<String>) -> Fut,
    Fut: Future<Output = Result<Page<T>, ShellError>>,
{
    let mut all = Page {
        records: Vec::new(),
        continuation: after,
    };
    for _ in 0..MAX_PAGES {
        let missing = wanted.saturating_sub(all.records.len() as u32);
        if missing == 0 {
            break;
        }
        let page = fetch(missing, all.continuation.take()).await?;
        all.records.extend(page.records);
        all.continuation = page.continuation;
        if all.continuation.is_none() {
            break;
        }
    }
    Ok(all)
}

#[cfg(test)]
#[path = "../../../tests/commands/access/observe_tests.rs"]
mod observe_tests;
