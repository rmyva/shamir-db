//! The data of records, keyed by field ids: a port of `lower-value.ts` and of
//! the row encoding in `lower-batch.ts`.

use shamir_query_types::filter::MAX_FILTER_DEPTH;

use super::filter_value::EXPRESSIONS;
use crate::json::{clip, tagged, Json, Members, Place, Tagged};
use crate::lower::engine::object;
use crate::lower::scope::{Operand, Scope};
use crate::lower::Lowering;
use crate::request::{Key, Wire};
use crate::NamedError;

/// Values inside each other, the outermost included. The decoder of a record
/// and of the other data gives up at the next one; inserted rows stay opaque
/// to it until they are stored.
const MAX_DATA_LEVELS: usize = 65;

/// Where data stands: only a written record may hold expressions.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Slot {
    Written,
    Literal,
}

impl<'j> Lowering<'_, 'j> {
    /// A value that is stored; an expression in it runs on the server.
    pub(in crate::lower) fn written(
        &self,
        json: &'j Json,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<Wire<'j>, NamedError> {
        self.data(json, Slot::Written, at, scope)
    }

    /// A value that is only data: `one_of`, a page key, `functional_args`.
    pub(in crate::lower) fn literal(
        &self,
        json: &'j Json,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<Wire<'j>, NamedError> {
        self.data(json, Slot::Literal, at, scope)
    }

    fn data(
        &self,
        json: &'j Json,
        slot: Slot,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<Wire<'j>, NamedError> {
        let scope = &scope.deeper(MAX_DATA_LEVELS, at)?;
        Ok(match json {
            Json::Null => Wire::Nil,
            Json::Bool(value) => Wire::Bool(*value),
            Json::Int(value) => Wire::I64(*value),
            Json::Fraction(value) => Wire::F64(*value),
            Json::Whole(_) => return Err(self.ambiguous_number(at)),
            Json::Str(text) => Wire::Str(text),
            Json::Array(items) => {
                let mut out = Vec::with_capacity(items.len());
                for (index, item) in items.iter().enumerate() {
                    out.push(self.data(item, slot, &at.index(index)?, scope)?);
                }
                Wire::Array(out)
            }
            Json::Object(_) => match tagged(json, at)? {
                Some(value) => self.tagged_data(value, slot, at, scope)?,
                None => {
                    let members = object(json, at)?;
                    if slot == Slot::Written && is_operand(members) {
                        self.executable(json, at, scope)?
                    } else {
                        refuse_reserved(members, slot, at)?;
                        self.record_data(members, slot, at, scope)?
                    }
                }
            },
        })
    }

    fn tagged_data(
        &self,
        value: Tagged<'j>,
        slot: Slot,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<Wire<'j>, NamedError> {
        Ok(match value {
            Tagged::Int(value) => Wire::I64(value),
            Tagged::Uint(value) => Wire::U64(value),
            Tagged::Float(value) if value.is_finite() => Wire::F64(value),
            Tagged::Bin(bytes) => Wire::Bin(bytes),
            // The wire has no decimal; both builders send the exact text.
            Tagged::Dec(text) => Wire::Str(text),
            Tagged::Map(map) => {
                let at = &at.key("$map")?;
                self.record_data(object(map, at)?, slot, at, scope)?
            }
            Tagged::Float(_) => return Err(at.refuse("a stored number has to be finite")),
            Tagged::Big(_) => {
                return Err(at.refuse("an integer beyond 64 bits has no form on the wire"));
            }
            Tagged::Set => {
                return Err(at.refuse("a request carries no sets: write an array"));
            }
        })
    }

    /// A map: every key is a field name, at any depth.
    fn record_data(
        &self,
        members: Members<'j>,
        slot: Slot,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<Wire<'j>, NamedError> {
        let mut out = Vec::new();
        for (name, value) in members.iter() {
            let here = &at.key(name)?;
            let id = self.field_id(scope.repo, name, here, scope)?;
            out.push((Key::Field(id), self.data(value, slot, here, scope)?));
        }
        Ok(Wire::Map(out))
    }

    fn executable(
        &self,
        json: &'j Json,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<Wire<'j>, NamedError> {
        // An operand is counted on its own, from its root.
        let root = Scope {
            operand: Operand::Inside,
            nesting: 0,
            ..*scope
        };
        let scope = &root.deeper(MAX_FILTER_DEPTH, at)?;
        Ok(Wire::Operand(Box::new(self.expression(json, at, scope)?)))
    }
}

/// Whether a map is an operand: it has an executable key (`isRowOperandMap`).
fn is_operand(members: Members<'_>) -> bool {
    members.iter().any(|(name, _)| is_executable(name))
}

/// `$ref` does not run on its own.
fn is_executable(name: &str) -> bool {
    name != "$ref" && EXPRESSIONS.contains(&name)
}

/// One key that starts with `$` would read as a tag or an expression, and an
/// executable key as an expression whatever stands beside it.
fn refuse_reserved(members: Members<'_>, slot: Slot, at: &Place<'_>) -> Result<(), NamedError> {
    let lone = members.single().filter(|(name, _)| name.starts_with('$'));
    let mut executable = members.iter().filter(|(name, _)| is_executable(name));
    let Some((name, _)) = lone.or_else(|| executable.next()) else {
        return Ok(());
    };
    let reason = match (slot, EXPRESSIONS.contains(&name)) {
        (Slot::Written, true) => "is readable only as an argument of $fn here",
        (Slot::Literal, true) => "is an expression, and only a value may stand here",
        (_, false) => "is no tag",
    };
    Err(at.refuse(format!(
        "{:?} {reason}; data with this key is written {{\"$map\": ...}}",
        clip(name)
    )))
}
