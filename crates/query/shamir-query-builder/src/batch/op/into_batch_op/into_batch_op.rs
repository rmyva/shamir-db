use shamir_query_types::batch::BatchOp;
use shamir_query_types::batch::SubBatchOp;
use shamir_query_types::call::CallOp;
use shamir_query_types::read::ReadQuery;
use shamir_query_types::write::{DeleteOp, InsertOp, SetOp, UpdateOp};

/// Anything convertible into a [`BatchOp`] **without a dictionary scope and
/// without any fallible builder step**.
///
/// Scope-bearing builders ([`crate::query::Query`], [`crate::write::Insert`])
/// deliberately have NO impl: their textual field spellings must be lowered
/// through an explicit [`crate::dict::FieldResolver`] scope, and an unknown
/// spelling is a typed refusal — never an implicit conversion that could
/// bypass (or panic on) the refusal. Use [`crate::batch::Batch::try_query`]
/// / [`crate::batch::Batch::try_insert`] (or build the wire DTO yourself and
/// register the pre-built op) instead.
pub trait IntoBatchOp {
    /// Convert into a batch operation.
    fn into_batch_op(self) -> BatchOp;
}

impl IntoBatchOp for BatchOp {
    fn into_batch_op(self) -> BatchOp {
        self
    }
}

impl IntoBatchOp for ReadQuery {
    fn into_batch_op(self) -> BatchOp {
        BatchOp::Read(self)
    }
}

impl IntoBatchOp for InsertOp {
    fn into_batch_op(self) -> BatchOp {
        BatchOp::Insert(self)
    }
}

impl IntoBatchOp for UpdateOp {
    fn into_batch_op(self) -> BatchOp {
        BatchOp::Update(self)
    }
}

impl IntoBatchOp for SetOp {
    fn into_batch_op(self) -> BatchOp {
        BatchOp::Set(self)
    }
}

impl IntoBatchOp for DeleteOp {
    fn into_batch_op(self) -> BatchOp {
        BatchOp::Delete(self)
    }
}

impl IntoBatchOp for CallOp {
    fn into_batch_op(self) -> BatchOp {
        BatchOp::Call(self)
    }
}

impl IntoBatchOp for SubBatchOp {
    fn into_batch_op(self) -> BatchOp {
        BatchOp::Batch(self)
    }
}
