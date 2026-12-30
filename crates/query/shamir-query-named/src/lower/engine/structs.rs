//! Members of a struct by their declared types: a port of `lowerStructValue`
//! (`lower-schema.ts`) and of the omission rules of `writeStructPayload`
//! (`root/payload.ts`).

use crate::json::{clip, Json, Members, Place};
use crate::lower::scope::Scope;
use crate::lower::Lowering;
use crate::request::{Key, Wire};
use crate::tables::{Fallback, Field, Ty};
use crate::{NamedError, NamedErrorKind};

/// The members of an object.
pub(in crate::lower) fn object<'j>(
    json: &'j Json,
    at: &Place<'_>,
) -> Result<Members<'j>, NamedError> {
    json.members()
        .ok_or_else(|| at.refuse(format!("expected an object, found {}", json.kind())))
}

impl<'j> Lowering<'_, 'j> {
    pub(in crate::lower) fn fields(&self, name: &str) -> Result<&'static [Field], NamedError> {
        self.tables
            .fields(name)
            .ok_or_else(|| self.contradiction(name))
    }

    /// A struct without a rule of its own.
    pub(in crate::lower) fn plain(
        &self,
        name: &str,
        members: Members<'j>,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<Wire<'j>, NamedError> {
        Ok(Wire::Map(self.members(
            self.fields(name)?,
            members,
            at,
            scope,
        )?))
    }

    pub(in crate::lower) fn members(
        &self,
        fields: &'static [Field],
        members: Members<'j>,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<Vec<(Key, Wire<'j>)>, NamedError> {
        self.refuse_unknown(fields, members, at)?;
        let mut out = Vec::with_capacity(fields.len());
        for field in fields {
            if let Some(value) = self.member(field, members, at, scope)? {
                out.push((Key::Id(field.id), value));
            }
        }
        Ok(out)
    }

    pub(in crate::lower) fn refuse_unknown(
        &self,
        fields: &[Field],
        members: Members<'_>,
        at: &Place<'_>,
    ) -> Result<(), NamedError> {
        let known = |name: &str| fields.iter().any(|field| field.name == name);
        match members.iter().find(|(name, _)| !known(name)) {
            None => Ok(()),
            Some((name, _)) if fields.is_empty() => {
                Err(at.key(name)?.refuse("no member is expected here"))
            }
            Some((name, _)) => {
                let names: Vec<&str> = fields.iter().map(|field| field.name).collect();
                Err(at.key(name)?.refuse(format!(
                    "there is no member {:?}; expected one of {}",
                    clip(name),
                    names.join(", ")
                )))
            }
        }
    }

    /// One member; `None` when the codec leaves it out.
    pub(in crate::lower) fn member(
        &self,
        field: &'static Field,
        members: Members<'j>,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<Option<Wire<'j>>, NamedError> {
        let given = members.get(field.name);
        let here = &at.key(field.name)?;
        let value = match (&field.ty, given) {
            // A cleared option inside an option is written, not left out.
            (Ty::Option(inner), Some(Json::Null)) if matches!(**inner, Ty::Option(_)) => {
                return Ok(Some(Wire::Nil));
            }
            (Ty::Named("OutputSlot"), None | Some(Json::Null | Json::Str(_))) => {
                Wire::U64(scope.slot)
            }
            (Ty::Named("OutputSlot"), Some(other)) => {
                return Err(here.refuse(format!(
                    "expected the label of the column, found {}",
                    other.kind()
                )));
            }
            (Ty::Named("OutputSlots" | "Scopes"), Some(_)) => {
                return Err(here.refuse("a named request does not carry this member"));
            }
            (Ty::Named("OutputSlots"), None) => self.output_slots(scope)?,
            (Ty::Named("Scopes"), None) => self.scope_table(field.skip.is_none(), here, scope)?,
            (ty, Some(json)) => self.value(ty, json, here, scope)?,
            (ty, None) => match &field.default {
                Some(Fallback::Value(value)) => value.clone(),
                Some(Fallback::Struct(name)) => self.plain(name, Members::EMPTY, here, scope)?,
                None if field.required => {
                    return Err(here.refuse("the member is missing; write null if it is meant"));
                }
                None if matches!(ty, Ty::Option(_)) => Wire::Nil,
                None => return Err(here.refuse("the member is missing")),
            },
        };
        Ok((field.skip.as_ref() != Some(&value)).then_some(value))
    }

    fn output_slots(&self, scope: &Scope<'_>) -> Result<Wire<'j>, NamedError> {
        let shape = scope
            .read
            .ok_or_else(|| self.contradiction("output_slots"))?;
        let slots = shape.group_slots().iter().copied();
        Ok(Wire::Array(slots.map(Wire::U64).collect()))
    }

    /// `[repo, incarnation]` of every repository the caller knows; a nested
    /// body inherits the table of the request.
    fn scope_table(
        &self,
        required: bool,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<Wire<'j>, NamedError> {
        if scope.bodies > 0 {
            return Ok(Wire::Array(Vec::new()));
        }
        let mut table = Vec::with_capacity(self.scope_repos.len());
        for repo in self.scope_repos {
            match self.names.incarnation(repo) {
                Some(incarnation) => table.push(Wire::Array(vec![
                    Wire::Str(repo),
                    Wire::Bin(incarnation.to_vec()),
                ])),
                None if required => {
                    return Err(at.fail(
                        NamedErrorKind::Name,
                        format!("repository {:?} has no dictionary to declare", clip(repo)),
                    ));
                }
                // The server judges a repository without a dictionary.
                None => {}
            }
        }
        Ok(Wire::Array(table))
    }
}
