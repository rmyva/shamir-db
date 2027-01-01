//! The operations of a batch as the rule reads them, whatever form the request
//! was written in.

use super::codes::MIGRATION;
use super::Deed;
use crate::batch::{BatchOp, BatchRequest};

/// The operations of one body.
#[derive(Debug, Clone, Default)]
pub struct Body {
    pub operations: Vec<Operation>,
    pub transactional: bool,
}

#[derive(Debug, Clone)]
pub enum Operation {
    /// One operation: its name on the wire, such as `create_table`, and what it
    /// does.
    One(&'static str, Deed),
    /// A nested body.
    Batch(Body),
    /// The body of a loop.
    Loop(Body),
}

impl Body {
    pub fn of(batch: &BatchRequest) -> Self {
        Self {
            operations: batch
                .queries
                .values()
                .map(|entry| Operation::of(&entry.op))
                .collect(),
            transactional: batch.transactional,
        }
    }

    /// Whether `test` holds for an operation of the body or of one under it.
    pub(super) fn any(&self, test: &dyn Fn(&str, Deed) -> bool) -> bool {
        self.operations.iter().any(|operation| match operation {
            Operation::One(name, deed) => test(name, *deed),
            Operation::Batch(body) | Operation::Loop(body) => body.any(test),
        })
    }

    /// Whether something in the body commits on its own, in a transaction too.
    pub(super) fn administers(&self) -> bool {
        self.any(&|_, deed| deed == Deed::Administers)
    }

    /// Whether nothing but its subscriptions is more than a read.
    pub(super) fn only_subscribes(&self) -> bool {
        !self.any(&|op, deed| deed != Deed::Reads && op != "subscribe")
    }
}

impl Operation {
    fn of(op: &BatchOp) -> Self {
        // `admin:` and the name on the wire; a step of a migration has its own.
        let activity = op.activity_name();
        let administrative = activity.strip_prefix("admin:").unwrap_or(activity);
        let name = match op {
            BatchOp::Batch(sub) => return Self::Batch(Body::of(&sub.batch)),
            BatchOp::ForEach(for_each) => return Self::Loop(Body::of(&for_each.batch)),
            BatchOp::Read(_) => "from",
            BatchOp::Insert(_) => "insert_into",
            BatchOp::Update(_) => "update",
            BatchOp::Set(_) => "set",
            BatchOp::Delete(_) => "delete_from",
            BatchOp::Call(_) => "call",
            BatchOp::Subscribe(_) => "subscribe",
            BatchOp::Unsubscribe(_) => "unsubscribe",
            BatchOp::ApplicationSchema(_) => MIGRATION,
            _ => administrative,
        };
        Self::One(name, Deed::of(name, Some(administrative)))
    }
}
