//! Write-operand vectors dispatched separately to keep strict-id codec trait
//! recursion bounded independently of the large core dispatch table.
use super::subscription_vectors::{observe_reject, roundtrip, ObserveFn, RoundtripFn};
use crate::write::{DVal, InsertConflict, SetOp, UpdateOp};

pub(in crate::wire::tests::wire_dictionary) const ACCEPT_TABLE: &[(&str, RoundtripFn)] = &[
    ("SetOp", roundtrip::<SetOp>),
    ("UpdateOp", roundtrip::<UpdateOp>),
    ("DVal", roundtrip::<DVal>),
    ("InsertConflict", roundtrip::<InsertConflict>),
];

pub(in crate::wire::tests::wire_dictionary) const REJECT_TABLE: &[(&str, ObserveFn)] = &[
    ("SetOp", observe_reject::<SetOp>),
    ("UpdateOp", observe_reject::<UpdateOp>),
    ("DVal", observe_reject::<DVal>),
    ("InsertConflict", observe_reject::<InsertConflict>),
];
