//! The wire dictionary as this crate reads it: `text/wire.txt` (generated),
//! `text/replies.txt` (types of the replies it does not describe), the
//! corrections of `overrides.rs`, and the defaults the dictionary only names.
//! Requests and replies are read by the same tables.

mod defaults;
mod model;
mod overrides;
mod read;
mod ty;

pub(crate) use model::{
    is_confirmed, EnumDef, EnumForm, Fallback, Field, Shape, Tables, TypeDef, Variant, HMAC,
};
pub(crate) use read::tables;
pub(crate) use ty::Ty;

#[cfg(test)]
pub(crate) use overrides::{Change, OVERRIDES};
#[cfg(test)]
pub(crate) use read::{parse_member, parse_text, REPLY_TEXT, WIRE_TEXT};
