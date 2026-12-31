//! An operation as the text of the request has it.

use super::{RequestPlan, RootPlan};
use crate::json::path_of;

/// An operation of a batch, for a message to the one who wrote it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedOperation {
    /// Its path, such as `$.batch.queries.a`.
    pub path: String,
    /// The member that names it, such as `drop_table`.
    pub op: &'static str,
}

impl RequestPlan {
    /// The operation in these slots, one slot for each body.
    pub(crate) fn operation(&self, slots: &[u64]) -> Option<NamedOperation> {
        let RootPlan::Batch { body, .. } = &self.root else {
            return None;
        };
        let (last, outer) = slots.split_last()?;
        let mut keys = vec!["batch"];
        let mut body = body;
        for slot in outer {
            let container = body.op(*slot)?;
            keys.extend(["queries", container.alias.as_str(), container.op]);
            body = container.nested()?;
        }
        let operation = body.op(*last)?;
        keys.extend(["queries", operation.alias.as_str()]);
        Some(NamedOperation {
            path: path_of(keys),
            op: operation.op,
        })
    }
}
