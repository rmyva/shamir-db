//! Field names and paths: a port of `field-path.ts`. A path is written with
//! names; numbers, the lowered form of the clients, are refused.

use crate::json::{clip, Json, Members, Place};
use crate::lower::scope::Scope;
use crate::lower::Lowering;
use crate::request::{Key, Wire};
use crate::{NamedError, NamedErrorKind};

impl<'j> Lowering<'_, 'j> {
    /// The id of one field name of the repository in scope.
    pub(super) fn field_id(
        &self,
        repo: &str,
        name: &str,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<u64, NamedError> {
        let id = self.names.field(repo, name, scope.usage, at);
        match id {
            Err(error) if scope.subscription && error.kind == NamedErrorKind::Name => Err(at.fail(
                NamedErrorKind::Name,
                format!(
                    "field {:?} cannot be used in a subscription: no record has it yet (write \
                     one record with it first, or subscribe as an account that may write): {}",
                    clip(name),
                    error.message
                ),
            )),
            id => id,
        }
    }

    /// `["a", "b"]`; where `bare` holds, also `"a"`.
    pub(in crate::lower) fn id_path(
        &self,
        json: &'j Json,
        bare: bool,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<Wire<'j>, NamedError> {
        let parts = match json {
            Json::Str(_) if bare => std::slice::from_ref(json),
            Json::Array(parts) if !parts.is_empty() => parts,
            Json::Array(_) => return Err(at.refuse("a field path names at least one field")),
            _ => {
                let expected = if bare {
                    "a field name or an array of field names"
                } else {
                    "an array of field names"
                };
                return Err(at.refuse(format!("expected {expected}, found {}", json.kind())));
            }
        };
        let mut ids = Vec::with_capacity(parts.len());
        for (index, part) in parts.iter().enumerate() {
            let place = at.index(index)?;
            let at = if json.as_array().is_some() {
                &place
            } else {
                at
            };
            let name = part.as_str().ok_or_else(|| {
                at.refuse(format!("expected a field name, found {}", part.kind()))
            })?;
            ids.push(Wire::U64(self.field_id(scope.repo, name, at, scope)?));
        }
        Ok(Wire::Array(ids))
    }

    /// A path, the record id as `{"identity": true}`, or, where output columns
    /// are visible, the label of one.
    pub(in crate::lower) fn field_target(
        &self,
        json: &'j Json,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<Wire<'j>, NamedError> {
        if scope.outputs {
            if let Some(slot) = scope.read.and_then(|shape| shape.output_of(json)) {
                return Ok(Wire::single(Wire::U64(slot)));
            }
        }
        match json {
            Json::Object(_) => identity(json, at),
            _ => self.id_path(json, true, at, scope),
        }
    }

    /// One field name, sent as a path of one part.
    pub(in crate::lower) fn field_name(
        &self,
        json: &'j Json,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<Wire<'j>, NamedError> {
        if json.as_array().is_some_and(|parts| parts.len() > 1) {
            return Err(at.refuse("expected one field name, not a path into a field"));
        }
        self.id_path(json, true, at, scope)
    }

    /// A field a write gives back: its name, or the record id.
    pub(in crate::lower) fn returning_field(
        &self,
        json: &'j Json,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<Wire<'j>, NamedError> {
        match json {
            Json::Object(_) => identity(json, at),
            _ => self.field_name(json, at, scope),
        }
    }

    /// The input of an aggregate: a path, or null for the whole row.
    pub(in crate::lower) fn aggregate_field(
        &self,
        json: &'j Json,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<Wire<'j>, NamedError> {
        let def = self.enumeration("AggregateField")?;
        let name = if *json == Json::Null { "All" } else { "Field" };
        let variant = def
            .variant(name)
            .ok_or_else(|| self.contradiction("AggregateField"))?;
        Ok(match json {
            Json::Null => Wire::U64(variant.id),
            _ => Wire::variant(variant.id, self.id_path(json, true, at, scope)?),
        })
    }
}

/// `{"identity": true}` -> `{1: nil}` (`read/core/field_path.rs`).
fn identity<'j>(json: &'j Json, at: &Place<'_>) -> Result<Wire<'j>, NamedError> {
    match json.members().and_then(Members::single) {
        Some(("identity", Json::Bool(true))) => Ok(Wire::Map(vec![(Key::Id(1), Wire::Nil)])),
        Some(("output", _)) => {
            Err(at.refuse("an output column is named by its label, not by a slot"))
        }
        _ => {
            Err(at.refuse("expected a field name, an array of field names or {\"identity\": true}"))
        }
    }
}
