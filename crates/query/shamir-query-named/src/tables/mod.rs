//! The wire dictionary as this crate reads it: `wire.txt` (generated), the
//! corrections of `overrides.rs`, and the defaults the dictionary only names.

mod defaults;
mod model;
mod overrides;
mod read;
mod ty;

pub(crate) use model::{EnumDef, EnumForm, Fallback, Field, Shape, Tables, TypeDef, Variant};
pub(crate) use read::tables;
pub(crate) use ty::Ty;

#[cfg(test)]
pub(crate) use overrides::{Change, OVERRIDES};
#[cfg(test)]
pub(crate) use read::{parse_member, parse_text, WIRE_TEXT};
