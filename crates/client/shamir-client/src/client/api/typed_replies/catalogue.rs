//! Typed projections for reply ids 11 (ListSubscriptions) and 12
//! (ListPublications).

use shamir_query_builder::ddl;
use shamir_query_types::batch::BatchResponse;
use shamir_query_types::read::receipts::{
    ListPublicationsReceipt, ListSubscriptionsReceipt, TypedReplyDto,
};
use shamir_query_types::read::OpSlot;

use crate::client::api::codec::{typed_reply_record, typed_reply_tag};
use crate::client::Client;
use crate::error::ClientError;

pub(crate) fn decode_list_subscriptions(
    response: &BatchResponse,
    slot: OpSlot,
) -> Result<ListSubscriptionsReceipt, ClientError> {
    match typed_reply_record(response, slot, "list_subscriptions")? {
        TypedReplyDto::ListSubscriptions(receipt) => Ok(receipt.clone()),
        other => Err(ClientError::Protocol(format!(
            "list_subscriptions: expected reply record 11 (ListSubscriptions), got typed reply {}",
            typed_reply_tag(other)
        ))),
    }
}

pub(crate) fn decode_list_publications(
    response: &BatchResponse,
    slot: OpSlot,
) -> Result<ListPublicationsReceipt, ClientError> {
    match typed_reply_record(response, slot, "list_publications")? {
        TypedReplyDto::ListPublications(receipt) => Ok(receipt.clone()),
        other => Err(ClientError::Protocol(format!(
            "list_publications: expected reply record 12 (ListPublications), got typed reply {}",
            typed_reply_tag(other)
        ))),
    }
}

impl Client {
    /// List replication subscriptions (reply id 11). The reply must carry
    /// the typed `ListSubscriptionsReceipt` at the builder-assigned slot.
    pub async fn list_subscriptions(
        &self,
        db: &str,
    ) -> Result<ListSubscriptionsReceipt, ClientError> {
        let (response, slot) = self
            .execute_single_typed_op(db, "list_subscriptions", ddl::list_subscriptions())
            .await?;
        decode_list_subscriptions(&response, slot)
    }

    /// List replication publications (reply id 12). The reply must carry
    /// the typed `ListPublicationsReceipt` at the builder-assigned slot.
    pub async fn list_publications(
        &self,
        db: &str,
    ) -> Result<ListPublicationsReceipt, ClientError> {
        let (response, slot) = self
            .execute_single_typed_op(db, "list_publications", ddl::list_publications())
            .await?;
        decode_list_publications(&response, slot)
    }
}
