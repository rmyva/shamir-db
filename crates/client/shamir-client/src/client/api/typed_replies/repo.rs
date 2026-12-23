//! Typed projection for reply id 15: `DescribeRepo` and the durability
//! `AlterRepo` receipt, keyed by the producing op's op-kind.

use shamir_query_builder::ddl;
use shamir_query_types::batch::BatchResponse;
use shamir_query_types::durability::DurabilityOverride;
use shamir_query_types::read::receipts::{
    AlterRepoDurabilityReceipt, DescribeRepoReceipt, RepoReceiptDto, TypedReplyDto,
};
use shamir_query_types::read::OpSlot;

use crate::client::api::codec::{typed_reply_record, typed_reply_tag};
use crate::client::Client;
use crate::error::ClientError;

pub(crate) fn decode_repo_receipt(
    response: &BatchResponse,
    slot: OpSlot,
) -> Result<RepoReceiptDto, ClientError> {
    match typed_reply_record(response, slot, "repo_receipt")? {
        TypedReplyDto::RepoReceipt(receipt) => Ok(receipt.clone()),
        other => Err(ClientError::Protocol(format!(
            "repo_receipt: expected reply record 15 (RepoReceipt), got typed reply {}",
            typed_reply_tag(other)
        ))),
    }
}

impl Client {
    /// Describe a repository (reply id 15, op-kind 0).
    pub async fn describe_repo_receipt(
        &self,
        db: &str,
        repo: &str,
    ) -> Result<DescribeRepoReceipt, ClientError> {
        let (response, slot) = self
            .execute_single_typed_op(db, "describe_repo", ddl::describe_repo(repo).build())
            .await?;
        match decode_repo_receipt(&response, slot)? {
            RepoReceiptDto::DescribeRepo(receipt) => Ok(receipt),
            RepoReceiptDto::AlterRepoDurability(_) => Err(ClientError::Protocol(
                "describe_repo: expected DescribeRepo receipt (op-kind 0), got AlterRepoDurability (op-kind 1)"
                    .to_string(),
            )),
        }
    }

    /// Alter a repository's durability override (reply id 15, op-kind 1).
    pub async fn alter_repo_durability_receipt(
        &self,
        db: &str,
        repo: &str,
        durability: Option<DurabilityOverride>,
    ) -> Result<AlterRepoDurabilityReceipt, ClientError> {
        let (response, slot) = self
            .execute_single_typed_op(
                db,
                "alter_repo",
                ddl::alter_repo(repo).durability(durability).build(),
            )
            .await?;
        match decode_repo_receipt(&response, slot)? {
            RepoReceiptDto::AlterRepoDurability(receipt) => Ok(receipt),
            RepoReceiptDto::DescribeRepo(_) => Err(ClientError::Protocol(
                "alter_repo: expected AlterRepoDurability receipt (op-kind 1), got DescribeRepo (op-kind 0)"
                    .to_string(),
            )),
        }
    }
}
