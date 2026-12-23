//! Wire dictionary codec: the BatchOp-60 dump reply payload (FK1 §B.2),
//! frozen shape for the ABI lane (FKD1 lane 2).

pub mod fault_table;
pub mod field_names;
pub mod named_view;
pub mod repo_scope;
pub mod snapshot;
pub mod storage_key;

pub use fault_table::*;
pub use field_names::*;
pub use named_view::*;
pub use repo_scope::*;
pub use snapshot::*;
pub use storage_key::*;
