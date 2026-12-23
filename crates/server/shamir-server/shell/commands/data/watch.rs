//! `data watch`: subscribe to one table, collect its changes for a bounded
//! time, unsubscribe.

use std::time::Duration;

use serde_json::{json, Value};
use shamir_client::{NamedChange, NamedPushData};
use shamir_query_builder::batch::{Batch, Subscribe};
use shamir_query_types::subscription_wire::SubscriptionDataOp;
use shamir_query_types::TableRef;
use tokio::time::error::Elapsed;
use tokio::time::Instant;

use crate::shell::connect::{request_error, SessionClient};
use crate::shell::output::{self, ShellError};

pub(in crate::shell) struct WatchWork {
    pub(super) database: String,
    pub(super) repo: String,
    pub(super) table: String,
    pub(super) events: u32,
    pub(super) seconds: u32,
    pub(super) initial: bool,
    pub(super) incarnations: bool,
}

impl WatchWork {
    /// cancel-safe: NO — the subscription stays until the session ends.
    pub(in crate::shell) async fn run(self, client: &SessionClient) -> Result<Value, ShellError> {
        let sdk = client.sdk();
        let db = self.database.as_str();
        let reply = sdk
            .execute_named(db, |batch, _| {
                let mut watch =
                    Subscribe::table(TableRef::with_repo(self.repo.clone(), self.table.clone()))
                        .deliver_records();
                if self.initial {
                    watch = watch.with_initial();
                }
                if self.incarnations {
                    watch = watch.incarnations();
                }
                Ok(batch.subscribe("watch", watch.build()))
            })
            .await
            .map_err(request_error)?;
        let mut subscription = sdk
            .named_subscription(&reply, &reply.handles)
            .map_err(request_error)?;
        let deadline = Instant::now() + Duration::from_secs(u64::from(self.seconds));
        let mut changes = Vec::new();
        let mut ended = None;
        while changes.len() < self.events as usize {
            let step = tokio::time::timeout_at(deadline, subscription.next()).await;
            let Some(push) = waited(step)? else {
                break;
            };
            match push.map_err(request_error)?.data {
                Some(NamedPushData::Change(change)) => changes.push(change_value(&change)?),
                // The server ends a watch with its reason, so a replaced
                // repository is not mistaken for a quiet table.
                Some(NamedPushData::ReactiveError(fault)) => {
                    ended = Some(fault.code.label());
                    break;
                }
                _ => {}
            }
        }
        let mut batch = Batch::new();
        batch.unsubscribe("unwatch", subscription.sub_id());
        let request = batch.try_build().map_err(|_| ShellError::Usage)?;
        sdk.execute(db, request).await.map_err(request_error)?;
        Ok(match ended {
            Some(reason) => json!({ "changes": changes, "ended": reason }),
            None => json!({ "changes": changes }),
        })
    }
}

/// One wait of a watch: `None` when its time ran out. A stream that ends by
/// itself has lost its connection.
fn waited<T>(step: Result<Option<T>, Elapsed>) -> Result<Option<T>, ShellError> {
    match step {
        Err(_) => Ok(None),
        Ok(Some(push)) => Ok(Some(push)),
        Ok(None) => Err(ShellError::ConnectionLost),
    }
}

fn change_value(change: &NamedChange) -> Result<Value, ShellError> {
    let mut row = json!({
        "table": output::sanitize(&change.table),
        "op": match change.op {
            SubscriptionDataOp::Put => "put",
            SubscriptionDataOp::Delete => "delete",
        },
        "key": output::value(&change.key)?,
        "value": change.value.as_ref().map(output::value).transpose()?,
        "commit_version": change.commit_version.to_string(),
    });
    if let Some(incarnation) = change.incarnation {
        row["incarnation"] = json!(hex::encode(incarnation));
    }
    Ok(row)
}

#[cfg(test)]
#[path = "tests/watch_tests.rs"]
mod watch_tests;
