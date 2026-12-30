//! The walk itself and the request root.

use std::cell::RefCell;
use std::rc::Rc;

use shamir_collections::{TFxMap, TMap};

use super::engine::object;
use super::scope::Scope;
use crate::json::{clip, Json, Place};
use crate::request::{repository_of, NameUse, Resolver, Wire};
use crate::tables::{Shape, Tables, Ty};
use crate::{NamedError, NamedErrorKind};

/// One walk over a request. It is the same for collecting the names and for
/// encoding; only the resolver differs.
pub(crate) struct Lowering<'n, 'j> {
    pub(super) tables: &'static Tables,
    pub(super) names: &'n dyn Resolver,
    /// The repositories to declare, in the order of the scope table.
    pub(super) scope_repos: &'j [String],
    /// The output columns of the reads `$query` went through, by the address of
    /// the entry: the request does not move during the walk.
    pub(super) columns: RefCell<TFxMap<usize, Rc<TMap<String, u64>>>>,
}

impl<'n, 'j> Lowering<'n, 'j> {
    pub(crate) fn new(
        tables: &'static Tables,
        names: &'n dyn Resolver,
        scope_repos: &'j [String],
    ) -> Self {
        Self {
            tables,
            names,
            scope_repos,
            columns: RefCell::default(),
        }
    }

    /// Lower the root: a port of `lowerDbRequest` (`db-bridge.ts`).
    pub(crate) fn request(&self, root: &'j Json, reads_only: bool) -> Result<Wire<'j>, NamedError> {
        let at = &Place::ROOT;
        let members = object(root, at)?;
        let at_op = at.key("op")?;
        let op = match members.get("op") {
            Some(Json::Str(op)) => op.as_str(),
            Some(other) => {
                return Err(at_op.refuse(format!(
                    "expected the name of a request, found {}",
                    other.kind()
                )));
            }
            None => return Err(at_op.refuse("a request names itself in this member")),
        };
        let def = self.enumeration("DbRequest")?;
        let variant = def.variant(op).ok_or_else(|| {
            at_op.refuse(format!(
                "there is no request {:?}; expected one of {}",
                clip(op),
                def.names()
            ))
        })?;
        let usage = if reads_only {
            NameUse::Read
        } else {
            NameUse::Write
        };
        // A cursor and a point read touch one repository, declared as theirs.
        let addressed = match op {
            "create_cursor" => members.get("query").and_then(Json::members),
            "get_record" => Some(members),
            _ => None,
        };
        let scope = &Scope::root(usage).in_repo(addressed.and_then(repository_of));
        let members = members.without_tag("op");
        let payload = match (variant.shape, variant.fields.first()) {
            (Shape::Unit, _) => {
                self.refuse_unknown(&[], members, at)?;
                return Ok(Wire::U64(variant.id));
            }
            (Shape::Newtype, Some(field)) => match field.ty {
                Ty::Named(name) => self.flattened(name, members, at, scope)?,
                _ => return Err(self.contradiction(op)),
            },
            (Shape::Newtype, None) => return Err(self.contradiction(op)),
            (Shape::Struct, _) => Wire::Map(self.members(&variant.fields, members, at, scope)?),
        };
        Ok(Wire::variant(variant.id, payload))
    }

    /// The tables name a type they do not describe the way the walk needs it.
    pub(super) fn contradiction(&self, name: &str) -> NamedError {
        NamedError::new(
            NamedErrorKind::Internal,
            "$",
            format!("the tables do not describe {name:?} as expected"),
        )
    }
}
