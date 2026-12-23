//! Operator requests on the journal holds of one repository of the database
//! in the request envelope. A hold keeps the journal a replica's first load
//! still needs; both operations require a superuser.

use serde::{Deserialize, Serialize};

use crate::read::QueryRecord;
use crate::write::DVal;

/// List the journal holds in force.
///
/// Wire form: `{ "list_journal_holds": "main" }` (the repository).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListJournalHoldsOp {
    pub list_journal_holds: String,
}

/// Cancel one journal hold, named as listed.
///
/// Wire form: `{ "cancel_journal_hold": "<id>", "repo": "main" }`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CancelJournalHoldOp {
    pub cancel_journal_hold: String,
    pub repo: String,
}

/// One hold as `list_journal_holds` reports it. The reply is one positional
/// record, `[repo, [[id, account, follower_id, node_id, floor,
/// expires_in_secs], ...]]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JournalHoldInfo {
    pub id: String,
    /// The follower's account; `None`, as the two below, for an export's hold.
    pub account: Option<String>,
    pub follower_id: Option<String>,
    pub node_id: Option<String>,
    /// First source version the hold keeps.
    pub floor: u64,
    pub expires_in_secs: u64,
}

impl JournalHoldInfo {
    /// The holds of a `list_journal_holds` record; `None` if it is not one.
    pub fn from_reply(record: &QueryRecord) -> Option<Vec<Self>> {
        let QueryRecord::Result(DVal::Array(reply), _) = record else {
            return None;
        };
        let [_, DVal::Array(rows)] = reply.as_slice() else {
            return None;
        };
        rows.iter().map(Self::from_row).collect()
    }

    fn from_row(row: &DVal) -> Option<Self> {
        let DVal::Array(fields) = row else {
            return None;
        };
        let [id, account, follower_id, node_id, floor, expires_in_secs] = fields.as_slice() else {
            return None;
        };
        Some(Self {
            id: text(id)??,
            account: text(account)?,
            follower_id: text(follower_id)?,
            node_id: text(node_id)?,
            floor: unsigned(floor)?,
            expires_in_secs: unsigned(expires_in_secs)?,
        })
    }
}

/// A string or nil; `None` for anything else.
fn text(value: &DVal) -> Option<Option<String>> {
    match value {
        DVal::String(text) => Some(Some(text.clone())),
        DVal::Null => Some(None),
        _ => None,
    }
}

fn unsigned(value: &DVal) -> Option<u64> {
    match value {
        DVal::Int(number) => u64::try_from(*number).ok(),
        DVal::Uint(number) => Some(*number),
        _ => None,
    }
}
