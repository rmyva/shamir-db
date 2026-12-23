//! Typed projections for reply id 20: buffer configuration GET/SET/ALTER.

use shamir_query_builder::ddl;
use shamir_query_types::admin::{BufferConfigDto, BufferConfigPatch};
use shamir_query_types::batch::{BatchOp, BatchResponse};
use shamir_query_types::read::receipts::{BufferConfigOpKind, BufferConfigReceipt, TypedReplyDto};
use shamir_query_types::read::OpSlot;

use crate::client::api::codec::{typed_reply_record, typed_reply_tag};
use crate::client::Client;
use crate::error::ClientError;

pub(crate) fn decode_buffer_config(
    response: &BatchResponse,
    slot: OpSlot,
) -> Result<BufferConfigReceipt, ClientError> {
    match typed_reply_record(response, slot, "buffer_config")? {
        TypedReplyDto::BufferConfig(receipt) => Ok(receipt.clone()),
        other => Err(ClientError::Protocol(format!(
            "buffer_config: expected reply record 20 (BufferConfig), got typed reply {}",
            typed_reply_tag(other)
        ))),
    }
}

fn expect_op_kind(
    receipt: BufferConfigReceipt,
    alias: &str,
    expected: BufferConfigOpKind,
) -> Result<BufferConfigReceipt, ClientError> {
    if receipt.op_kind != expected {
        return Err(ClientError::Protocol(format!(
            "{alias}: expected BufferConfig receipt op-kind {expected:?}, got {:?}",
            receipt.op_kind
        )));
    }
    Ok(receipt)
}

impl Client {
    async fn send_buffer_config_op(
        &self,
        db: &str,
        alias: &str,
        op: BatchOp,
    ) -> Result<BufferConfigReceipt, ClientError> {
        let (response, slot) = self.execute_single_typed_op(db, alias, op).await?;
        decode_buffer_config(&response, slot)
    }

    /// Read a table's buffer configuration (reply id 20, op-kind Get).
    pub async fn get_buffer_config(
        &self,
        db: &str,
        repo: &str,
        table: &str,
    ) -> Result<BufferConfigReceipt, ClientError> {
        let op = ddl::get_buffer_config(table).repo(repo).build();
        let receipt = self
            .send_buffer_config_op(db, "get_buffer_config", op)
            .await?;
        expect_op_kind(receipt, "get_buffer_config", BufferConfigOpKind::Get)
    }

    /// Replace a table's buffer configuration (reply id 20, op-kind Set).
    /// Refused with `buffer_config_no_effect` where it cannot act; see
    /// [`BufferConfigDto`].
    pub async fn set_buffer_config(
        &self,
        db: &str,
        repo: &str,
        table: &str,
        config: BufferConfigDto,
    ) -> Result<BufferConfigReceipt, ClientError> {
        let op = ddl::set_buffer_config(table, config).repo(repo).build();
        let receipt = self
            .send_buffer_config_op(db, "set_buffer_config", op)
            .await?;
        expect_op_kind(receipt, "set_buffer_config", BufferConfigOpKind::Set)
    }

    /// Patch a table's buffer configuration (reply id 20, op-kind Alter).
    pub async fn alter_buffer_config(
        &self,
        db: &str,
        repo: &str,
        table: &str,
        patch: BufferConfigPatch,
    ) -> Result<BufferConfigReceipt, ClientError> {
        let op = ddl::alter_buffer_config(table, patch).repo(repo).build();
        let receipt = self
            .send_buffer_config_op(db, "alter_buffer_config", op)
            .await?;
        expect_op_kind(receipt, "alter_buffer_config", BufferConfigOpKind::Alter)
    }
}
