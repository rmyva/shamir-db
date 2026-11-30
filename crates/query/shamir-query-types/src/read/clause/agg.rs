//! Aggregation types — AggFunc and AggregateField.

use serde::{Deserialize, Serialize};

use crate::filter::FieldPath;
use crate::wire::codec::WireCodec;

/// Aggregation functions
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AggFunc {
    Count,
    Sum,
    Avg,
    Min,
    Max,
}

/// Field for aggregation
#[derive(Debug, Clone, PartialEq, WireCodec)]
#[serde(remote = "Self", untagged)]
#[wire_codec(crate = "crate")]
pub enum AggregateField {
    /// Regular field
    Field(FieldPath),
    /// All fields (*)
    All,
}
