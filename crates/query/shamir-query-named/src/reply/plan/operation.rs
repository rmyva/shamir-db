//! What each operation of a request answers with (`request-plan.ts`).

use shamir_query_types::batch::refusal::{Deed, Effects};

use super::Labels;

/// What a request keeps for its reply.
#[derive(Debug, Default)]
pub(crate) struct RequestPlan {
    pub(crate) root: RootPlan,
    /// What a refusal of it may leave on the server.
    pub(crate) effects: Effects,
    pub(crate) db: Option<String>,
}

/// The correlation id of a batch as the request has it.
#[derive(Debug)]
pub(crate) enum CallerId {
    Number(u64),
    /// The wire has no place for it and carries 0.
    Text(String),
}

/// What the reply to a request holds.
#[derive(Debug, Default)]
pub(crate) enum RootPlan {
    /// Nothing the request would have to name.
    #[default]
    Plain,
    Batch {
        id: CallerId,
        body: BodyPlan,
    },
    /// The rows of one read: a new cursor or a point read.
    Rows(OpPlan),
    /// A later page of a cursor: only the request that opened it can name it.
    Page,
}

/// The operations of one body, by their slots.
#[derive(Debug, Default)]
pub(crate) struct BodyPlan {
    pub(crate) ops: Vec<OpPlan>,
    pub(crate) transactional: bool,
}

#[derive(Debug)]
pub(crate) struct OpPlan {
    pub(crate) alias: String,
    /// The repository whose dictionary names the rows.
    pub(crate) repo: String,
    /// The member that names the operation, such as `from` or `create_table`.
    pub(crate) op: &'static str,
    pub(crate) deed: Deed,
    pub(crate) kind: OpKind,
}

#[derive(Debug)]
pub(crate) enum OpKind {
    /// A read; `None` for `SELECT *`, whose rows are whole records.
    Read(Option<Labels>),
    /// A nested body, its results by alias.
    Batch(BodyPlan),
    /// A loop, one such set of results per turn.
    Loop(BodyPlan),
    /// `subscribe` and `unsubscribe`, answered by a grant.
    Subscription,
    Other {
        /// The operation in the table of the positional replies
        /// (`ADMIN_REPLY_MEMBERS`).
        reply_key: &'static str,
        /// What the operation is about, where its reply does not say it: the
        /// value of the member that names it, or the table of a list.
        subject: Option<String>,
        /// The names an `interner_touch` asked for.
        names: Vec<String>,
    },
}

impl BodyPlan {
    /// The operation of a slot.
    pub(in crate::reply) fn op(&self, slot: u64) -> Option<&OpPlan> {
        self.ops.get(usize::try_from(slot).ok()?)
    }
}

impl OpPlan {
    /// The operations of the body this one runs.
    pub(in crate::reply) fn nested(&self) -> Option<&BodyPlan> {
        match &self.kind {
            OpKind::Batch(body) | OpKind::Loop(body) => Some(body),
            _ => None,
        }
    }
}
