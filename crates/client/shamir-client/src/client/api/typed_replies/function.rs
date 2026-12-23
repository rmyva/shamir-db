//! Typed projections for reply id 17: `DescribeFunction` (op-kind 0) and
//! `ListValidators` bindings (op-kind 1).

use shamir_query_builder::ddl;
use shamir_query_types::batch::BatchResponse;
use shamir_query_types::read::receipts::{
    DescribeFunctionReceipt, FunctionValidatorReceiptDto, ListValidatorsReceipt, TypedReplyDto,
};
use shamir_query_types::read::OpSlot;

use crate::client::api::codec::{typed_reply_record, typed_reply_tag};
use crate::client::Client;
use crate::error::ClientError;

pub(crate) fn decode_function_validator_receipt(
    response: &BatchResponse,
    slot: OpSlot,
) -> Result<FunctionValidatorReceiptDto, ClientError> {
    match typed_reply_record(response, slot, "function_validator_receipt")? {
        TypedReplyDto::FunctionValidatorReceipt(receipt) => Ok(receipt.clone()),
        other => Err(ClientError::Protocol(format!(
            "function_validator_receipt: expected reply record 17 (FunctionValidatorReceipt), got typed reply {}",
            typed_reply_tag(other)
        ))),
    }
}

impl Client {
    /// Describe a stored function (reply id 17, op-kind 0).
    pub async fn describe_function(
        &self,
        db: &str,
        name: &str,
    ) -> Result<DescribeFunctionReceipt, ClientError> {
        let (response, slot) = self
            .execute_single_typed_op(db, "describe_function", ddl::describe_function(name))
            .await?;
        match decode_function_validator_receipt(&response, slot)? {
            FunctionValidatorReceiptDto::DescribeFunction(receipt) => Ok(receipt),
            FunctionValidatorReceiptDto::ListValidators(_) => Err(ClientError::Protocol(
                "describe_function: expected DescribeFunction receipt (op-kind 0), got ListValidators (op-kind 1)"
                    .to_string(),
            )),
        }
    }

    /// List validator bindings for a table (reply id 17, op-kind 1).
    pub async fn list_validators(
        &self,
        db: &str,
        repo: &str,
        table: &str,
    ) -> Result<ListValidatorsReceipt, ClientError> {
        let op = ddl::list_validators(table).db(db).repo(repo).build();
        let (response, slot) = self
            .execute_single_typed_op(db, "list_validators", op)
            .await?;
        match decode_function_validator_receipt(&response, slot)? {
            FunctionValidatorReceiptDto::ListValidators(receipt) => Ok(receipt),
            FunctionValidatorReceiptDto::DescribeFunction(_) => Err(ClientError::Protocol(
                "list_validators: expected ListValidators receipt (op-kind 1), got DescribeFunction (op-kind 0)"
                    .to_string(),
            )),
        }
    }
}
