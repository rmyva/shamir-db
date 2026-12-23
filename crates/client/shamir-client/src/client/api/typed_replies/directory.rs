//! Typed projections for reply id 26: the list directory family
//! (Users, Functions, Validators, FunctionFolders).

use shamir_query_builder::ddl;
use shamir_query_types::batch::{BatchOp, BatchResponse};
use shamir_query_types::read::receipts::{
    FunctionDirectoryEntry, ListDirectoryReceipt, TypedReplyDto, UserDirectoryEntry,
    ValidatorDirectoryEntry,
};
use shamir_query_types::read::OpSlot;

use crate::client::api::codec::{typed_reply_record, typed_reply_tag};
use crate::client::Client;
use crate::error::ClientError;

pub(crate) fn decode_list_directory(
    response: &BatchResponse,
    slot: OpSlot,
) -> Result<ListDirectoryReceipt, ClientError> {
    match typed_reply_record(response, slot, "list_directory")? {
        TypedReplyDto::ListDirectory(receipt) => Ok(receipt.clone()),
        other => Err(ClientError::Protocol(format!(
            "list_directory: expected reply record 26 (ListDirectory), got typed reply {}",
            typed_reply_tag(other)
        ))),
    }
}

fn wrong_target(alias: &str, expected: &str, got: &ListDirectoryReceipt) -> ClientError {
    let actual = match got {
        ListDirectoryReceipt::Users(_) => "Users",
        ListDirectoryReceipt::Functions(_) => "Functions",
        ListDirectoryReceipt::Validators(_) => "Validators",
        ListDirectoryReceipt::FunctionFolders(_) => "FunctionFolders",
    };
    ClientError::Protocol(format!(
        "{alias}: expected directory target {expected}, got {actual}"
    ))
}

impl Client {
    async fn list_directory_op(
        &self,
        db: &str,
        alias: &str,
        op: BatchOp,
    ) -> Result<ListDirectoryReceipt, ClientError> {
        let (response, slot) = self.execute_single_typed_op(db, alias, op).await?;
        decode_list_directory(&response, slot)
    }

    /// List users (reply id 26, target Users).
    pub async fn list_users(&self, db: &str) -> Result<Vec<UserDirectoryEntry>, ClientError> {
        let receipt = self
            .list_directory_op(db, "list_users", ddl::list_users())
            .await?;
        match receipt {
            ListDirectoryReceipt::Users(entries) => Ok(entries),
            other => Err(wrong_target("list_users", "Users", &other)),
        }
    }

    /// List functions (reply id 26, target Functions).
    pub async fn list_functions(
        &self,
        db: &str,
    ) -> Result<Vec<FunctionDirectoryEntry>, ClientError> {
        let receipt = self
            .list_directory_op(db, "list_functions", ddl::list_functions().build())
            .await?;
        match receipt {
            ListDirectoryReceipt::Functions(entries) => Ok(entries),
            other => Err(wrong_target("list_functions", "Functions", &other)),
        }
    }

    /// List all registered validators (reply id 26, target Validators).
    pub async fn list_all_validators(
        &self,
        db: &str,
    ) -> Result<Vec<ValidatorDirectoryEntry>, ClientError> {
        let receipt = self
            .list_directory_op(db, "list_all_validators", ddl::list_all_validators())
            .await?;
        match receipt {
            ListDirectoryReceipt::Validators(entries) => Ok(entries),
            other => Err(wrong_target("list_all_validators", "Validators", &other)),
        }
    }

    /// List explicitly created function folders (reply id 26, target
    /// FunctionFolders).
    pub async fn list_function_folders(&self, db: &str) -> Result<Vec<String>, ClientError> {
        let receipt = self
            .list_directory_op(
                db,
                "list_function_folders",
                ddl::list_function_folders().build(),
            )
            .await?;
        match receipt {
            ListDirectoryReceipt::FunctionFolders(entries) => Ok(entries),
            other => Err(wrong_target(
                "list_function_folders",
                "FunctionFolders",
                &other,
            )),
        }
    }
}
