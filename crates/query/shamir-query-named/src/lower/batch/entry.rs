//! `BatchRequest`, its `queries` and one entry of them.

use shamir_query_types::batch::MAX_BATCH_OP_DEPTH;

use super::body::MAX_OPERATIONS;
use super::Body;
use crate::json::{clip, Json, Members, Place};
use crate::lower::engine::{object, text, unsigned};
use crate::lower::scope::Scope;
use crate::lower::Lowering;
use crate::request::{repository_of, Key, Wire};
use crate::{NamedError, NamedErrorKind};

/// Members of an entry that stand beside those of its operation.
const ENTRY_MEMBERS: &[&str] = &["return_result", "after", "when", "abort_on_skip"];

impl<'j> Lowering<'_, 'j> {
    pub(in crate::lower) fn batch_request(
        &self,
        members: Members<'j>,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<Wire<'j>, NamedError> {
        // A label for the caller's own logs; the wire has retired it.
        if let Some(name) = members.get("name") {
            text(name, &at.key("name")?)?;
        }
        let body = match members.get("queries") {
            Some(queries) => {
                let at = &at.key("queries")?;
                Body::of(object(queries, at)?, at)?
            }
            None => Body::default(),
        };
        let only = members.get("return_only").and_then(Json::as_array);
        if only.is_some_and(|aliases| aliases.len() > MAX_OPERATIONS) {
            return Err(at.key("return_only")?.fail(
                NamedErrorKind::Limit,
                format!("a body returns at most {MAX_OPERATIONS} operations"),
            ));
        }
        let scope = Scope {
            body: Some(&body),
            ..*scope
        };
        self.plain("BatchRequest", members.without_tag("name"), at, &scope)
    }

    /// The correlation id is unsigned on the wire. A text stays with the
    /// caller, who gets it back with the reply.
    pub(in crate::lower) fn request_id(
        &self,
        json: &'j Json,
        at: &Place<'_>,
    ) -> Result<Wire<'j>, NamedError> {
        match json {
            Json::Str(_) => Ok(Wire::U64(0)),
            _ => Ok(Wire::U64(unsigned(json, u64::MAX, at)?)),
        }
    }

    pub(in crate::lower) fn queries(
        &self,
        json: &'j Json,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<Wire<'j>, NamedError> {
        let mut entries = Vec::new();
        for ((alias, entry), slot) in object(json, at)?.iter().zip(0..) {
            entries.push((Key::Id(slot), self.entry(entry, &at.key(alias)?, scope)?));
        }
        Ok(Wire::Map(entries))
    }

    /// `QueryEntry`: the operation stands flat beside the members of the entry.
    fn entry(
        &self,
        json: &'j Json,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<Wire<'j>, NamedError> {
        if scope.bodies >= MAX_BATCH_OP_DEPTH {
            return Err(at.fail(
                NamedErrorKind::Limit,
                format!("operations nest deeper than {MAX_BATCH_OP_DEPTH} levels"),
            ));
        }
        let members = object(json, at)?;
        let operation = members.without(ENTRY_MEMBERS);
        let scope = &scope.in_repo(repository_of(operation));
        let mut out = Vec::with_capacity(1 + ENTRY_MEMBERS.len());
        for field in self.fields("QueryEntry")? {
            let value = if field.name == "op" {
                Some(self.operation(operation, at, scope)?)
            } else {
                self.member(field, members, at, scope)?
            };
            out.extend(value.map(|value| (Key::Id(field.id), value)));
        }
        Ok(Wire::Map(out))
    }

    /// An alias of the same body, as its slot.
    pub(in crate::lower) fn op_alias(
        &self,
        json: &'j Json,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<Wire<'j>, NamedError> {
        let alias = text(json, at)?;
        scope
            .body
            .and_then(|body| body.get(alias))
            .map(|alias| Wire::U64(alias.slot))
            .ok_or_else(|| at.refuse(format!("there is no operation {:?} here", clip(alias))))
    }
}
