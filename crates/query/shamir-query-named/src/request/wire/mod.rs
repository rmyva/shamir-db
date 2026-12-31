//! The typed tree between the named form and the bytes, and its encoder.

mod encode;
mod tree;

pub(crate) use encode::{encode, OPERAND_TAG};
pub(crate) use tree::{Key, Wire};
