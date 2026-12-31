//! What the Rust builders make of the request rows of `named_vectors.json`, by
//! the names of the rows.

mod admin;
mod app;
mod catalogue;
mod reads;
mod roots;
mod writes;

pub(super) use app::{built, more, offline_only, App, CANNOT};
