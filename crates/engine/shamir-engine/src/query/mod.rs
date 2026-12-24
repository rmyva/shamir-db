//! Query layer: batch execution over the `read` / `write` / `filter` /
//! `admin` DTOs and evaluation re-exported from `shamir-engine-query` and
//! `shamir-query-types`.
//!
//! Requests are built with `shamir-query-builder`; the wire format (numeric
//! operation and field ids) is specified in
//! `docs/guide-docs/client-server-protocol-spec/`. Access is checked by the
//! DAC of `ShamirDb::execute_as` before a batch reaches this layer.

pub mod batch;
// Shape keys live here (not in the instance layer) so `query::batch` can
// reach them without an upward edge.
pub mod shapes;
// #1548 S1: the evaluation leaf lives in `shamir-engine-query`; re-exported
// so every `crate::query::{admin, auth, filter, read, write}::…` path holds.
#[doc(no_inline)]
pub use shamir_engine_query::query::{admin, auth, filter, read, write};

pub use crate::table::TableResolver;
pub use batch::{
    execute_batch, BatchError, BatchLimits, BatchOp, BatchPlan, BatchPlanner, BatchRequest,
    BatchResponse, QueryEntry, QueryPath, QueryReference,
};
pub use filter::{FieldPath, Filter, FilterExpr, FilterExprOp, FilterValue};
pub use read::{
    AggFunc, AggregateField, DdlOpKind, DdlOpState, DdlOpStatus, GroupBy, NullsOrder, OrderBy,
    OrderByItem, OrderDirection, Pagination, PaginationInfo, QueryResult, QueryStats, ReadQuery,
    Select, SelectExpr, SelectExprValue, SelectItem,
};
// `TableRef` lives in shamir-query-types now; re-exported here so
// `crate::query::TableRef` paths inside the engine keep resolving.
pub use shamir_query_types::call::CallOp;
pub use shamir_query_types::TableRef;
pub use write::{DeleteOp, InsertOp, SetOp, UpdateOp, UpdateReturnMode, UpdateSelect, WriteResult};
