//! Subscription pushes with their rows keyed by names.

use std::sync::Arc;

use shamir_collections::TFxSet;
use shamir_connect::common::push_envelope::PushEnvelope;
use shamir_query_types::batch::BatchResponse;
use shamir_query_types::subscription_wire::{
    decode_subscription_data, SubscriptionData, SubscriptionDataOp,
};
use shamir_query_types::wire::WireFault;
use shamir_query_types::write::DVal;
use shamir_types::types::value::QueryValue;

use super::namer::Pins;
use super::plan::{Absent, SubscribePlan};
use crate::client::subscription::SubscriptionHandle;
use crate::error::{ClientError, CloseCause};
use crate::Client;

/// One changed record of a subscribed table.
#[derive(Debug, Clone, PartialEq)]
pub struct NamedChange {
    pub table: String,
    pub op: SubscriptionDataOp,
    /// Storage key of the record.
    pub key: QueryValue,
    /// The new record; `None` for deletes and key-only delivery.
    pub value: Option<QueryValue>,
    /// `0` for the initial snapshot.
    pub commit_version: u64,
    pub source_ordinal: u64,
    /// Incarnation of the table, when the subscription asked for it
    /// (`Subscribe::incarnations`).
    pub incarnation: Option<[u8; 16]>,
}

/// The payload of one push.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum NamedPushData {
    Change(Box<NamedChange>),
    /// Reply of the reactive batch or call, rows named.
    Reactive(Box<BatchResponse>),
    ReactiveError(Box<WireFault>),
}

/// One push: the envelope as received and its named payload, if it has one
/// (`ready`, `gap`, `closed` carry none).
#[derive(Debug, Clone)]
pub struct NamedPush {
    pub envelope: PushEnvelope,
    pub data: Option<NamedPushData>,
}

/// A live subscription whose pushes arrive named; see
/// [`Client::named_subscription`].
pub struct NamedSubscription<'a> {
    client: &'a Client,
    db: String,
    handle: SubscriptionHandle,
    plan: Arc<SubscribePlan>,
    /// Incarnations the subscribe request declared: pushed ids belong to them.
    pinned: Pins,
    /// Received and not yet returned: keeps [`Self::next`] cancel-safe.
    pending: Option<PushEnvelope>,
}

impl<'a> NamedSubscription<'a> {
    pub(crate) fn new(
        client: &'a Client,
        db: String,
        sub_id: u64,
        plan: Arc<SubscribePlan>,
        pinned: Pins,
    ) -> Self {
        Self {
            client,
            db,
            handle: client.subscribe_push(sub_id),
            plan,
            pinned,
            pending: None,
        }
    }

    pub fn sub_id(&self) -> u64 {
        self.handle.sub_id
    }

    /// The next push, or `None` once the subscription ended.
    pub async fn next(&mut self) -> Option<Result<NamedPush, ClientError>> {
        if self.pending.is_none() {
            self.pending = self.handle.next().await;
        }
        let envelope = self.pending.clone()?;
        let named = self.name(envelope).await;
        self.pending = None;
        Some(named)
    }

    /// Why the subscription ended; see [`SubscriptionHandle::termination`].
    pub fn termination(&mut self) -> Option<CloseCause> {
        self.handle.termination()
    }

    async fn name(&self, envelope: PushEnvelope) -> Result<NamedPush, ClientError> {
        let Some(bytes) = envelope.data.as_deref() else {
            return Ok(NamedPush {
                envelope,
                data: None,
            });
        };
        let decoded = decode_subscription_data(bytes)
            .map_err(|error| ClientError::Protocol(format!("subscription push: {error}")))?;
        let data = match decoded {
            SubscriptionData::Records(record) => {
                let (key, value) = self
                    .values(record.source_ordinal, &record.key, record.value.as_ref())
                    .await?;
                NamedPushData::Change(Box::new(NamedChange {
                    table: record.table,
                    op: record.op,
                    key,
                    value,
                    commit_version: record.commit_version,
                    source_ordinal: record.source_ordinal,
                    incarnation: record.incarnation,
                }))
            }
            SubscriptionData::Keys(record) => {
                let (key, value) = self
                    .values(record.source_ordinal, &record.key, None)
                    .await?;
                NamedPushData::Change(Box::new(NamedChange {
                    table: record.table,
                    op: record.op,
                    key,
                    value,
                    commit_version: record.commit_version,
                    source_ordinal: record.source_ordinal,
                    incarnation: record.incarnation,
                }))
            }
            SubscriptionData::ReactiveSuccess(mut response) => {
                if let Some(plan) = &self.plan.reactive {
                    let mut repos = TFxSet::default();
                    plan.collect_repos(&mut repos);
                    let repos: Vec<String> = repos.into_iter().collect();
                    let results = self
                        .client
                        .name_with(
                            &self.db,
                            &repos,
                            &[],
                            &Absent::default(),
                            &self.pinned,
                            |naming| naming.results(plan, &response.results),
                        )
                        .await?;
                    response.results = results;
                }
                NamedPushData::Reactive(response)
            }
            SubscriptionData::ReactiveError(error) => {
                NamedPushData::ReactiveError(Box::new(error.error))
            }
        };
        Ok(NamedPush {
            envelope,
            data: Some(data),
        })
    }

    async fn values(
        &self,
        source_ordinal: u64,
        key: &DVal,
        value: Option<&DVal>,
    ) -> Result<(QueryValue, Option<QueryValue>), ClientError> {
        let repo = usize::try_from(source_ordinal)
            .ok()
            .and_then(|ordinal| self.plan.sources.get(ordinal))
            .ok_or_else(|| {
                ClientError::Protocol(format!(
                    "subscription push names unknown source {source_ordinal}"
                ))
            })?;
        let repos = [repo.clone()];
        let (key, value) = self
            .client
            .name_with(
                &self.db,
                &repos,
                &[],
                &Absent::default(),
                &self.pinned,
                |naming| {
                    Ok((
                        naming.value(repo, key),
                        value.map(|value| naming.value(repo, value)),
                    ))
                },
            )
            .await?;
        let unnamed = || ClientError::Protocol("subscription push could not be named".into());
        Ok((
            key.ok_or_else(unnamed)?,
            value.map(|value| value.ok_or_else(unnamed)).transpose()?,
        ))
    }
}
