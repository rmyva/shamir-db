//! The aliases of one batch body and the parameters it is called with. The
//! wire knows both by their position.

use shamir_collections::TMap;
use shamir_query_types::batch::BatchLimits;

use crate::json::{clip, Json, Members, Place};
use crate::{NamedError, NamedErrorKind};

/// Operations one body may hold, and as many bindings: the decoder refuses
/// more.
pub(super) const MAX_OPERATIONS: usize = BatchLimits::CEILING.max_queries;

/// One operation of a body, by its alias.
#[derive(Debug, Clone, Copy)]
pub(in crate::lower) struct Alias<'j> {
    pub(in crate::lower) slot: u64,
    pub(in crate::lower) entry: &'j Json,
}

/// The operations of one body, numbered from 0 in their order
/// (`assignBodySlots`).
#[derive(Debug, Default)]
pub(in crate::lower) struct Body<'j>(TMap<&'j str, Alias<'j>>);

impl<'j> Body<'j> {
    pub(super) fn of(queries: Members<'j>, at: &Place<'_>) -> Result<Self, NamedError> {
        if queries.iter().nth(MAX_OPERATIONS).is_some() {
            return Err(at.fail(
                NamedErrorKind::Limit,
                format!("a body holds at most {MAX_OPERATIONS} operations"),
            ));
        }
        let mut body = Self::default();
        for ((name, entry), slot) in queries.iter().zip(0..) {
            let alias = checked_name(name, &at.key(name)?)?;
            if body.0.insert(alias, Alias { slot, entry }).is_some() {
                return Err(given_twice(alias, &at.key(name)?));
            }
        }
        Ok(body)
    }

    pub(in crate::lower) fn get(&self, alias: &str) -> Option<Alias<'j>> {
        self.0.get(base_name(alias)).copied()
    }

    /// The operations with their aliases, in the order of their slots.
    pub(super) fn operations(&self) -> impl Iterator<Item = (&'j str, &'j Json)> + '_ {
        self.0.iter().map(|(alias, found)| (*alias, found.entry))
    }
}

/// The bindings of a nested body, numbered from 0 in their order.
#[derive(Debug, Default)]
pub(in crate::lower) struct Params<'j>(TMap<&'j str, u64>);

impl<'j> Params<'j> {
    pub(super) fn of(bind: Members<'j>, at: &Place<'_>) -> Result<Self, NamedError> {
        if bind.iter().nth(MAX_OPERATIONS).is_some() {
            return Err(at.fail(
                NamedErrorKind::Limit,
                format!("a body takes at most {MAX_OPERATIONS} bindings"),
            ));
        }
        let mut params = Self::default();
        for ((name, _), slot) in bind.iter().zip(0..) {
            let param = checked_name(name, &at.key(name)?)?;
            if params.0.insert(param, slot).is_some() {
                return Err(given_twice(param, &at.key(name)?));
            }
        }
        Ok(params)
    }

    /// The one binding of a loop: its current element.
    pub(super) fn row(name: &'j str, at: &Place<'_>) -> Result<Self, NamedError> {
        let mut params = Self::default();
        params.0.insert(checked_name(name, at)?, 0);
        Ok(params)
    }

    pub(in crate::lower) fn get(&self, name: &str) -> Option<u64> {
        self.0.get(base_name(name)).copied()
    }
}

/// A leading `@` marks an alias where it is read and is no part of it.
pub(in crate::lower) fn base_name(name: &str) -> &str {
    name.strip_prefix('@').unwrap_or(name)
}

/// A decimal number is a slot, not a name.
fn checked_name<'j>(name: &'j str, at: &Place<'_>) -> Result<&'j str, NamedError> {
    if !name.is_empty() && name.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(at.refuse(format!(
            "{:?} is a number: it would be taken for a slot, not for a name",
            clip(name)
        )));
    }
    Ok(base_name(name))
}

fn given_twice(name: &str, at: &Place<'_>) -> NamedError {
    at.refuse(format!(
        "{:?} is given twice; a leading `@` is no part of the name",
        clip(name)
    ))
}
