//! The way back: from a numeric request to its named form, by the tables that
//! `lower` goes forward by. Field ids get the names of the dictionary that gave
//! them, slots the aliases and labels the builder kept.
//!
//! A member that says what it would mean when it is left out is left out. What
//! would be read as something else is refused; what cannot be read at all is left
//! to the reader of the form, which sees the text before it is sent.

mod batch;
mod engine;
mod path;
mod raising;
mod read;
mod value;

pub(crate) use raising::{Raising, Spelling};
