//! What the place of a value inherits from the request around it: a port of
//! `BridgeContext` (`lower-schema.ts`).

use super::batch::{Body, Params};
use super::read::ReadShape;
use crate::json::Place;
use crate::request::{NameUse, MAIN};
use crate::{NamedError, NamedErrorKind};

/// The context of one place.
#[derive(Debug, Clone, Copy)]
pub(super) struct Scope<'s> {
    /// The repository whose dictionary the field names belong to.
    pub(super) repo: &'s str,
    /// Whether an unknown name matches nothing or has to exist; every operation
    /// of a batch sets it.
    pub(super) usage: NameUse,
    /// Inside a subscription: it lives on, so its names have to exist.
    pub(super) subscription: bool,
    /// Inside a filter: a literal is only compared.
    pub(super) comparison: bool,
    pub(super) operand: Operand,
    /// The operations `$query` and `after` may name.
    pub(super) body: Option<&'s Body<'s>>,
    /// The bindings `$param` may name.
    pub(super) params: Option<&'s Params<'s>>,
    /// How many operations stand around this body; a nested one inherits the
    /// scope table of the request.
    pub(super) bodies: usize,
    /// How many filters, values or expressions stand around this place.
    pub(super) nesting: usize,
    pub(super) read: Option<&'s ReadShape<'s>>,
    /// Where a one-part field name may be the label of an output column.
    pub(super) outputs: bool,
    /// The position in the nearest list: the output slot of a select item.
    pub(super) slot: u64,
}

/// Whether a value stands in an executable operand of a written record. A
/// `$ref` is valid there only as an argument of a function.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Operand {
    Outside,
    Inside,
    FunctionArgument,
}

impl<'s> Scope<'s> {
    pub(super) fn root() -> Self {
        Self {
            repo: MAIN,
            usage: NameUse::Read,
            subscription: false,
            comparison: false,
            operand: Operand::Outside,
            body: None,
            params: None,
            bodies: 0,
            nesting: 0,
            read: None,
            outputs: false,
            slot: 0,
        }
    }

    /// The scope of an operation on `repo`; without one it stays as it is.
    pub(super) fn in_repo(self, repo: Option<&'s str>) -> Self {
        Self {
            repo: repo.unwrap_or(self.repo),
            ..self
        }
    }

    /// The scope inside the filter, value or expression in this place. The
    /// server refuses more than `limit` of them in each other.
    pub(super) fn deeper(self, limit: usize, at: &Place<'_>) -> Result<Self, NamedError> {
        if self.nesting >= limit {
            return Err(at.fail(
                NamedErrorKind::Limit,
                format!("nested deeper than {limit} levels"),
            ));
        }
        Ok(Self {
            nesting: self.nesting + 1,
            ..self
        })
    }

    /// The scope of a part of an operand; outside of one nothing changes.
    pub(super) fn part_of_operand(self, part: Operand) -> Self {
        Self {
            operand: match self.operand {
                Operand::Outside => Operand::Outside,
                Operand::Inside | Operand::FunctionArgument => part,
            },
            ..self
        }
    }
}
