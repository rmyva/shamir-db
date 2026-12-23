//! The documented text form of commands that take a document: JSON read from a
//! file or from standard input. Every object is strict: an unknown key is
//! refused, so a misspelt `where` cannot widen a delete.

mod batch;
mod filter;
mod query;
mod source;
mod value;
mod write;

pub(in crate::shell) use batch::{BatchDoc, IsolationArg, OpDoc};
pub(in crate::shell) use filter::{field_path, FieldPath};
pub(in crate::shell) use source::{parse, read_bounded, read_file};
pub(in crate::shell) use value::{Literal, Tree};
