//! A Pull page whose event is above the reply's reported head (#2213): the
//! follower loop terminates with `EventAboveHead` before applying anything,
//! the supervisor persists `resync_required` with the real reason and a later
//! `reconcile()` never restarts it.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use shamir_db::ShamirDb;
use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::wire::repl::ReplResponse;

use crate::replication::error::ReplError;
use crate::replication::source::ReplSource;
use crate::replication::supervisor::{ReplSourceFactory, SubscriptionSupervisor};

use super::{
    bookmark, build_db, create_profile_and_subscription, items_row_counter, single_insert_event,
    sub_state, wait_for_sub_state,
};

/// Replies with one event at leader version 1 while reporting head 0.
struct HeadBelowEventSource {
    events: Vec<u8>,
    pulls: AtomicUsize,
}

#[async_trait]
impl ReplSource for HeadBelowEventSource {
    async fn hello(&self, _node: &str) -> Result<ReplResponse, ReplError> {
        Err(ReplError::Transport("fixture starts with Pull".into()))
    }

    async fn pull(
        &self,
        _db: &str,
        _repo: &str,
        _from: u64,
        _limit: u32,
        _wait: Option<u32>,
    ) -> Result<ReplResponse, ReplError> {
        self.pulls.fetch_add(1, Ordering::AcqRel);
        Ok(ReplResponse::Pull {
            schema_digest: None,
            repo_lineage_id: Some([1; 16]),
            history_epoch: Some(0),
            gap_first: None,
            gap_through: None,
            leader_epoch: 1,
            events: self.events.clone(),
            gap_at: None,
            current_version: 0,
        })
    }
}

/// Raw catalogue read of one subscription row's `status_message`.
async fn status_message(follower: &ShamirDb, name: &str) -> Option<String> {
    let table = follower.system_store().subscriptions_table().await.ok()?;
    let interner = table.interner_for_test().get().await.ok()?;
    let name_target = interner
        .get_ind("name")
        .and_then(|key| shamir_query_types::read::FieldId::new(key.id()))
        .and_then(|id| shamir_query_types::read::IdPath::new(vec![id]))
        .map(shamir_query_types::read::FieldTarget::Source)?;
    let refs = shamir_db::types::common::new_map();
    let ctx = shamir_db::query::filter::FilterContext::new(interner, &refs);
    let query = shamir_db::query::read::ReadQuery::new("subscriptions").filter(
        shamir_db::query::filter::Filter::Eq {
            field: name_target,
            value: shamir_db::query::filter::FilterValue::String(name.to_string()),
        },
    );
    let result = table.read(&query, &ctx).await.ok()?;
    result.records.first().and_then(|r| {
        r.as_value()
            .get("status_message")
            .and_then(|v| v.as_str())
            .map(String::from)
    })
}

/// Counterfactual: without the head check the event is applied (row counter
/// 1, bookmark 1) and the subscription stays active, so every assertion below
/// turns red.
#[tokio::test]
async fn event_above_head_marks_resync_required_and_stays_stopped() {
    let follower = build_db().await;
    create_profile_and_subscription(&follower).await;
    let source = Arc::new(HeadBelowEventSource {
        events: wire_encode(
            &crate::replication::follower_loop::test_support::wire_events(&single_insert_event()),
        )
        .unwrap(),
        pulls: AtomicUsize::new(0),
    });
    let shared = source.clone();
    let factory: ReplSourceFactory = Arc::new(move |_| shared.clone());
    let sup = SubscriptionSupervisor::new(follower.clone(), factory, "follower-1")
        .with_poll_wait_ms(20)
        .with_max_iterations(50);

    sup.reconcile().await;
    wait_for_sub_state(&follower, "resync_required").await;

    let message = status_message(&follower, "sub_a").await;
    assert!(
        message.as_deref().is_some_and(|message| {
            message.contains("event at leader version 1")
                && message.contains("exceeds reported head 0")
        }),
        "persisted status must preserve the EventAboveHead reason: {message:?}"
    );
    assert_eq!(
        items_row_counter(&follower).await,
        0,
        "no event of the refused page may be applied"
    );
    assert_eq!(
        bookmark(&follower).await,
        0,
        "the bookmark must not advance"
    );
    assert_eq!(source.pulls.load(Ordering::Acquire), 1);

    sup.reconcile().await;
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_eq!(
        sub_state(&follower, "sub_a").await.as_deref(),
        Some("resync_required"),
        "reconcile() must not restart a resync_required subscription"
    );
    assert_eq!(source.pulls.load(Ordering::Acquire), 1);
    sup.stop_all().await;
}
