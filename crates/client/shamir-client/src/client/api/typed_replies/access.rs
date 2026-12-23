//! Typed projection for reply id 16: the access-control tree and the
//! chmod/chown/chgrp acknowledgements (op-kinds 1-3).

use shamir_query_builder::ddl;
use shamir_query_types::admin::ResourceRef;
use shamir_query_types::batch::BatchResponse;
use shamir_query_types::read::receipts::{
    AccessAckReceipt, AccessTreeReceipt, ChgrpAckReceipt, ChmodAckReceipt, ChownAckReceipt,
    TypedReplyDto,
};
use shamir_query_types::read::OpSlot;

use crate::client::api::codec::{typed_reply_record, typed_reply_tag};
use crate::client::Client;
use crate::error::ClientError;

pub(crate) fn decode_access_tree(
    response: &BatchResponse,
    slot: OpSlot,
) -> Result<AccessTreeReceipt, ClientError> {
    match typed_reply_record(response, slot, "access_tree")? {
        TypedReplyDto::AccessTree(receipt) => Ok(receipt.clone()),
        other => Err(ClientError::Protocol(format!(
            "access_tree: expected reply record 16 (AccessTree), got typed reply {}",
            typed_reply_tag(other)
        ))),
    }
}

pub(crate) fn decode_access_ack(
    response: &BatchResponse,
    slot: OpSlot,
    family: &str,
) -> Result<AccessAckReceipt, ClientError> {
    match typed_reply_record(response, slot, family)? {
        TypedReplyDto::AccessAck(receipt) => Ok(receipt.clone()),
        other => Err(ClientError::Protocol(format!(
            "{family}: expected reply record 16 (AccessAck), got typed reply {}",
            typed_reply_tag(other)
        ))),
    }
}

/// Name the access-ack op-kind that arrived (diagnostics for refusals).
fn access_ack_kind(receipt: &AccessAckReceipt) -> &'static str {
    match receipt {
        AccessAckReceipt::Chmod(_) => "Chmod (op-kind 1)",
        AccessAckReceipt::Chown(_) => "Chown (op-kind 2)",
        AccessAckReceipt::Chgrp(_) => "Chgrp (op-kind 3)",
    }
}

impl Client {
    /// Request the access-control tree (reply id 16).
    pub async fn access_tree(&self, db: &str) -> Result<AccessTreeReceipt, ClientError> {
        let (response, slot) = self
            .execute_single_typed_op(db, "access_tree", ddl::access_tree().build())
            .await?;
        decode_access_tree(&response, slot)
    }

    /// Change mode bits on a securable resource (admin-shell R5 PR4).
    /// SCRAM sessions only; the request is signed with [`Client::sign_op`]
    /// for `db`, and the server remains authoritative (superuser + `Manage`
    /// on the target + tag verification). The tag is never returned or logged.
    pub async fn chmod(
        &self,
        db: &str,
        resource: ResourceRef,
        mode: u16,
    ) -> Result<ChmodAckReceipt, ClientError> {
        let op = self.sign_op(db, ddl::chmod(resource, mode))?;
        let (response, slot) = self.execute_single_typed_op(db, "chmod", op).await?;
        match decode_access_ack(&response, slot, "chmod")? {
            AccessAckReceipt::Chmod(receipt) => Ok(receipt),
            other => Err(ClientError::Protocol(format!(
                "chmod: expected ChmodAck receipt (op-kind 1), got {}",
                access_ack_kind(&other)
            ))),
        }
    }

    /// Change owner on a securable resource (admin-shell R5 PR4); see
    /// [`Self::chmod`] for the signing and authorization contract.
    pub async fn chown(
        &self,
        db: &str,
        resource: ResourceRef,
        owner: u64,
    ) -> Result<ChownAckReceipt, ClientError> {
        let op = self.sign_op(db, ddl::chown(resource, owner))?;
        let (response, slot) = self.execute_single_typed_op(db, "chown", op).await?;
        match decode_access_ack(&response, slot, "chown")? {
            AccessAckReceipt::Chown(receipt) => Ok(receipt),
            other => Err(ClientError::Protocol(format!(
                "chown: expected ChownAck receipt (op-kind 2), got {}",
                access_ack_kind(&other)
            ))),
        }
    }

    /// Change group on a securable resource, or clear it with `None`
    /// (admin-shell R5 PR4); see [`Self::chmod`] for the signing and
    /// authorization contract.
    pub async fn chgrp(
        &self,
        db: &str,
        resource: ResourceRef,
        group: Option<u64>,
    ) -> Result<ChgrpAckReceipt, ClientError> {
        let op = self.sign_op(db, ddl::chgrp(resource, group))?;
        let (response, slot) = self.execute_single_typed_op(db, "chgrp", op).await?;
        match decode_access_ack(&response, slot, "chgrp")? {
            AccessAckReceipt::Chgrp(receipt) => Ok(receipt),
            other => Err(ClientError::Protocol(format!(
                "chgrp: expected ChgrpAck receipt (op-kind 3), got {}",
                access_ack_kind(&other)
            ))),
        }
    }
}
