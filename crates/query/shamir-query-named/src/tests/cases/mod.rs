//! Named requests and what the Rust builder makes of the same request. The
//! JSON text is the subject of these tests, so it is written out.

mod admin;
mod case;
mod ddl;
mod reads;
mod roots;
mod writes;

pub(super) use admin::{admin, migrations};
pub(super) use case::{
    hex, names_for, request_of, vector_hex, vectors, Case, Dictionary, MAIN_NAMES, SECOND,
    SECOND_NAMES,
};
pub(super) use ddl::ddl;
pub(super) use reads::{filters, reads};
pub(super) use roots::roots;
pub(super) use writes::{batches, streams, writes};
