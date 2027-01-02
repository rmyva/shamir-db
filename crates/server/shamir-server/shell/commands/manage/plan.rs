//! One planned command: what it does, how it is confirmed and its work.

use serde::de::DeserializeOwned;
use serde_json::{Map, Value};
use shamir_client::is_long_operation;
use shamir_query_builder::batch::Batch;
use shamir_query_types::batch::BatchOp;
use shamir_query_types::read::{admin_reply_members, OpSlot, QueryRecord, QueryResult};
use shamir_query_types::write::DVal;
use zeroize::Zeroizing;

use super::catalogue::BufferWork;
use super::code::CodeWork;
use super::migrate::SchemaMigrationWork;
use super::named::DdlWork;
use super::operate::OperateWork;
use super::replication::ReplWork;
use super::users::UserWork;
use crate::shell::commands::data::document::{parse, read_file};
use crate::shell::commands::data::{DataWork, OpenTx, TxWork, WatchWork};
use crate::shell::commands::observe::ObserveWork;
use crate::shell::connect::{request_error, SessionClient};
use crate::shell::output::{self, ShellError};

/// A command refused while it was planned or while its input was read; the
/// detail is local text for stderr.
pub(in crate::shell) struct Refusal {
    pub(in crate::shell) error: ShellError,
    pub(in crate::shell) detail: Option<String>,
}

impl Refusal {
    pub(in crate::shell) fn document(detail: impl Into<String>) -> Self {
        Self {
            error: ShellError::InvalidDocument,
            detail: Some(detail.into()),
        }
    }
}

impl From<ShellError> for Refusal {
    fn from(error: ShellError) -> Self {
        Self {
            error,
            detail: None,
        }
    }
}

/// What has to be answered before anything is sent.
pub(in crate::shell) enum Guard {
    /// Changes nothing.
    Read,
    /// Changes state: `--yes` or an interactive `yes`.
    Change { yes: bool },
    /// Destroys data: says what is lost, then asks.
    Destroy { yes: bool, loss: String },
    /// User drops are confirmed by the dispatcher's stored-name flow.
    UserDrop {
        yes: bool,
        requested: String,
        if_exists: bool,
    },
}

pub(in crate::shell) struct Plan {
    /// Stable command id (JSON v1 `command` field).
    pub(in crate::shell) id: &'static str,
    /// Wire operation label (JSON v1 `op` field).
    pub(in crate::shell) op: &'static str,
    pub(in crate::shell) guard: Guard,
    /// The batch runs on the profile's routing database.
    pub(in crate::shell) needs_db: bool,
    pub(in crate::shell) work: Work,
}

impl Plan {
    /// One admin operation on the routing database.
    pub(super) fn admin(
        id: &'static str,
        op: &'static str,
        guard: Guard,
        batch_op: BatchOp,
        reply: Reply,
    ) -> Self {
        Self {
            id,
            op,
            guard,
            needs_db: true,
            work: Work::Op {
                op: Box::new(batch_op),
                reply,
            },
        }
    }
}

/// How the reply of one admin operation is shown.
#[derive(Debug, Clone, Copy)]
pub(in crate::shell) enum Reply {
    /// `{"ok": true}`.
    Ack,
    /// The server's positional echo, named by the reply table of this key.
    Fields(&'static str),
}

pub(in crate::shell) enum Work {
    Op { op: Box<BatchOp>, reply: Reply },
    Account(Box<UserWork>),
    Buffer(Box<BufferWork>),
    Ddl(Box<DdlWork>),
    Code(Box<CodeWork>),
    Replication(Box<ReplWork>),
    Operate(Box<OperateWork>),
    Migration(Box<SchemaMigrationWork>),
    Data(Box<DataWork>),
    Tx(TxWork),
    Watch(Box<WatchWork>),
    Observe(Box<ObserveWork>),
}

impl Work {
    /// The user spelling carried by an admin operation (only user drops).
    pub(in crate::shell) fn drop_user_name(&self) -> Option<&str> {
        let Self::Op { op, .. } = self else {
            return None;
        };
        match op.as_ref() {
            BatchOp::DropUser(drop) => Some(&drop.drop_user),
            _ => None,
        }
    }

    /// Replace the target of a confirmed user drop with the exact spelling
    /// that was displayed to the operator. Scripted drops do not call this.
    pub(in crate::shell) fn set_drop_user_name(&mut self, name: String) -> bool {
        let Self::Op { op, .. } = self else {
            return false;
        };
        let BatchOp::DropUser(drop) = op.as_mut() else {
            return false;
        };
        drop.drop_user = name;
        true
    }

    /// The command reads a new account password after the login.
    pub(in crate::shell) fn wants_new_password(&self) -> bool {
        matches!(self, Self::Account(account) if account.wants_password())
    }

    pub(in crate::shell) fn set_password(&mut self, password: Zeroizing<Vec<u8>>) {
        if let Self::Account(account) = self {
            account.set_password(password);
        }
    }

    /// The document still has to be read from standard input.
    pub(in crate::shell) fn awaits_document(&self) -> bool {
        match self {
            Self::Data(data) => data.awaits_document(),
            Self::Migration(migration) => migration.awaits_document(),
            _ => false,
        }
    }

    pub(in crate::shell) fn load_document(&mut self, bytes: &[u8]) -> Result<(), Refusal> {
        match self {
            Self::Data(data) => data.load_document(bytes),
            Self::Migration(migration) => migration.load_document(bytes),
            _ => Ok(()),
        }
    }

    pub(in crate::shell) fn needs_session(&self) -> bool {
        matches!(self, Self::Tx(_))
    }

    /// The server runs this to completion however long it takes, so it gets
    /// no deadline (the SDK rule, `is_long_operation`).
    pub(in crate::shell) fn is_long(&self) -> bool {
        match self {
            Self::Op { op, .. } => is_long_operation(op),
            // Of the definitions only `create table` is quick.
            Self::Ddl(work) => !matches!(**work, DdlWork::CreateTable { .. }),
            Self::Migration(work) => work.is_apply(),
            _ => false,
        }
    }

    /// cancel-safe: NO — a sent request may still execute.
    pub(in crate::shell) async fn run(
        self,
        client: &SessionClient,
        db: Option<&str>,
        tx: &mut Option<OpenTx>,
    ) -> Result<Value, ShellError> {
        match self {
            Self::Op { op, reply } => {
                let result = send(client, routing(db)?, *op).await?;
                project(reply, &result)
            }
            Self::Account(work) => work.run(client, db).await,
            Self::Buffer(work) => work.run(client, routing(db)?).await,
            Self::Ddl(work) => work.run(client, routing(db)?).await,
            Self::Code(work) => work.run(client, routing(db)?).await,
            Self::Replication(work) => work.run(client, db).await,
            Self::Operate(work) => work.run(client, db).await,
            Self::Migration(work) => work.run(client, routing(db)?).await,
            Self::Data(work) => work.run(client, tx).await,
            Self::Tx(work) => work.run(client, tx).await,
            Self::Watch(work) => work.run(client).await,
            Self::Observe(work) => work.run(client, routing(db)?).await,
        }
    }
}

/// The document of a command that takes it from `--file` only.
pub(super) fn load<T: DeserializeOwned>(path: &str) -> Result<T, Refusal> {
    parse(&read_file(path)?)
}

pub(super) fn routing(db: Option<&str>) -> Result<&str, ShellError> {
    db.ok_or(ShellError::Usage)
}

/// Sign what the server confirms by HMAC, send the operation as a batch of
/// one on `db` and return its result.
pub(super) async fn send(
    client: &SessionClient,
    db: &str,
    op: BatchOp,
) -> Result<QueryResult, ShellError> {
    let sdk = client.sdk();
    let op = sdk.sign_op(db, op).map_err(request_error)?;
    let mut batch = Batch::new();
    let slot = OpSlot(batch.op("result", op).slot());
    let request = batch.try_build().map_err(|_| ShellError::Usage)?;
    let mut response = sdk.execute(db, request).await.map_err(request_error)?;
    let result = response
        .results
        .swap_remove(&slot)
        .ok_or(ShellError::Server)?;
    if result.skipped {
        return Err(ShellError::Server);
    }
    Ok(result)
}

/// The values of the positional echo of an admin operation.
pub(super) fn echo(result: &QueryResult) -> Result<&[DVal], ShellError> {
    match result.records.as_slice() {
        [QueryRecord::Result(DVal::Array(values), _)] => Ok(values),
        _ => Err(ShellError::Server),
    }
}

pub(super) fn project(reply: Reply, result: &QueryResult) -> Result<Value, ShellError> {
    let mut out = Map::new();
    match reply {
        Reply::Ack => {
            out.insert("ok".into(), Value::Bool(true));
        }
        Reply::Fields(key) => {
            let values = echo(result)?;
            let names = admin_reply_members(key, values.len()).ok_or(ShellError::Server)?;
            for (name, value) in names.iter().zip(values) {
                out.insert((*name).to_owned(), output::dval_value(value)?);
            }
        }
    }
    if let Some(op_id) = result.op_id {
        out.insert("op_id".into(), Value::String(op_id.to_string()));
    }
    Ok(Value::Object(out))
}
