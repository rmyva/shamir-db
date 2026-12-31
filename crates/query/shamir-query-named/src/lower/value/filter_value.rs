//! Filters and the values in them, literals and expressions: a port of
//! `lower-filter.ts`.

use shamir_query_types::filter::MAX_FILTER_DEPTH;

use crate::json::{clip, tagged, Json, Members, Place, Tagged};
use crate::lower::engine::{object, text};
use crate::lower::scope::{Operand, Scope};
use crate::lower::Lowering;
use crate::request::Wire;
use crate::NamedError;

/// The keys that make an object an expression.
pub(crate) const EXPRESSIONS: [&str; 7] = [
    "$ref", "$query", "$fn", "$expr", "$cond", "$param", "$event",
];

/// Members of the event of a subscription, in the order of their numbers
/// (`ReactiveEventField` in `filter_value.rs`).
pub(crate) const EVENT_MEMBERS: [&str; 4] = ["table", "op", "key", "commit_version"];

/// Variants of `FilterValue` (`filter_value.rs`).
mod id {
    pub(super) const NULL: u64 = 0;
    pub(super) const BOOL: u64 = 1;
    pub(super) const INT: u64 = 2;
    pub(super) const FLOAT: u64 = 3;
    pub(super) const BINARY: u64 = 4;
    pub(super) const STRING: u64 = 5;
    pub(super) const ARRAY: u64 = 6;
    pub(super) const FIELD_REF: u64 = 7;
    pub(super) const QUERY_REF: u64 = 8;
    pub(super) const FN_CALL: u64 = 9;
    pub(super) const EXPR: u64 = 10;
    pub(super) const COND: u64 = 11;
    pub(super) const PARAM: u64 = 12;
    pub(super) const EVENT: u64 = 16;
}

impl<'j> Lowering<'_, 'j> {
    /// A condition: the variants by the table, their literals only compared.
    pub(in crate::lower) fn filter(
        &self,
        json: &'j Json,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<Wire<'j>, NamedError> {
        let scope = Scope {
            comparison: true,
            operand: Operand::Outside,
            ..scope.deeper(MAX_FILTER_DEPTH, at)?
        };
        let members = object(json, at)?;
        self.tagged_variant(self.enumeration("Filter")?, "op", members, at, &scope)
    }

    pub(in crate::lower) fn filter_value(
        &self,
        json: &'j Json,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<Wire<'j>, NamedError> {
        // A value never names an output column.
        let scope = &Scope {
            outputs: false,
            ..scope.deeper(MAX_FILTER_DEPTH, at)?
        };
        let integer = |value: i64| Wire::variant(id::INT, Wire::I64(value));
        let string = |text: &'j str| Wire::variant(id::STRING, Wire::Str(text));
        Ok(match json {
            Json::Null => Wire::U64(id::NULL),
            Json::Bool(value) => Wire::variant(id::BOOL, Wire::Bool(*value)),
            Json::Int(value) => integer(*value),
            Json::Fraction(value) => Wire::variant(id::FLOAT, Wire::F64(*value)),
            Json::Whole(_) => return Err(self.ambiguous_number(at)),
            Json::Str(text) => string(text),
            Json::Array(items) => {
                let scope = &scope.part_of_operand(Operand::Inside);
                let mut out = Vec::with_capacity(items.len());
                for (index, item) in items.iter().enumerate() {
                    out.push(self.filter_value(item, &at.index(index)?, scope)?);
                }
                Wire::variant(id::ARRAY, Wire::Array(out))
            }
            Json::Object(_) => match tagged(json, at)? {
                None => self.expression(json, at, scope)?,
                Some(Tagged::Int(value)) => integer(value),
                Some(Tagged::Dec(text)) => string(text),
                Some(Tagged::Bin(bytes)) => Wire::variant(id::BINARY, Wire::Bin(bytes)),
                Some(Tagged::Float(value)) if value.is_finite() => {
                    Wire::variant(id::FLOAT, Wire::F64(value))
                }
                // There is no unsigned literal: a filter compares the decimal
                // text, with a stored integer above `i64` by value; anywhere
                // else the text could be stored.
                Some(Tagged::Uint(_) | Tagged::Big(_)) => match self.integer_text(json) {
                    Some(text) if scope.comparison => string(text),
                    _ => {
                        return Err(at.refuse(
                            "an integer beyond i64 has no literal here: write it as a value of \
                             a record, or its decimal text to compare it",
                        ));
                    }
                },
                Some(Tagged::Float(_)) => return Err(at.refuse("expected a finite number")),
                Some(Tagged::Set | Tagged::Map(_)) => return Err(self.no_literal(json, at)),
            },
        })
    }

    /// The text inside an integer tag.
    fn integer_text(&self, json: &'j Json) -> Option<&'j str> {
        let (_, text) = json.members().and_then(Members::single)?;
        text.as_str()
    }

    /// `{"$fn": ...}` and the others.
    pub(super) fn expression(
        &self,
        json: &'j Json,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<Wire<'j>, NamedError> {
        let members = object(json, at)?;
        let mut present = EXPRESSIONS.iter().filter_map(|key| {
            let body = members.get(key)?;
            Some((*key, body))
        });
        let (Some((key, body)), None) = (present.next(), present.next()) else {
            return Err(self.no_literal(json, at));
        };
        let beside =
            |(name, _): &(&str, &Json)| *name != key && !(key == "$query" && *name == "path");
        if let Some((name, _)) = members.iter().find(beside) {
            return Err(at.key(name)?.refuse(format!(
                "{key:?} takes no such member; stored data with this key is written \
                 {{\"$map\": ...}}"
            )));
        }
        let here = &at.key(key)?;
        Ok(match key {
            "$ref" => {
                if scope.operand == Operand::Inside {
                    return Err(here.refuse(
                        "a field of the record is readable only as an argument of $fn here",
                    ));
                }
                Wire::variant(
                    id::FIELD_REF,
                    Wire::single(self.field_target(body, here, scope)?),
                )
            }
            "$query" => Wire::variant(id::QUERY_REF, self.query_ref(body, members, at, scope)?),
            "$fn" => Wire::variant(id::FN_CALL, Wire::single(self.function(body, here, scope)?)),
            "$expr" => {
                let scope = &scope.part_of_operand(Operand::Inside);
                let body = self.plain("FilterExpr", object(body, here)?, here, scope)?;
                Wire::variant(id::EXPR, Wire::single(body))
            }
            "$cond" => {
                let scope = &scope.part_of_operand(Operand::Inside);
                let body = self.plain("Cond", object(body, here)?, here, scope)?;
                Wire::variant(id::COND, Wire::single(body))
            }
            "$param" => {
                let name = text(body, here)?;
                let slot = scope.params.and_then(|params| params.get(name));
                let slot = slot.ok_or_else(|| {
                    here.refuse(format!("there is no binding {:?} here", clip(name)))
                })?;
                Wire::variant(id::PARAM, Wire::single(Wire::U64(slot)))
            }
            _ => {
                let name = text(body, here)?;
                let member = EVENT_MEMBERS
                    .iter()
                    .zip(0..)
                    .find(|(known, _)| **known == name);
                let (_, number) = member.ok_or_else(|| {
                    here.refuse(format!(
                        "{:?} is not one of {}",
                        clip(name),
                        EVENT_MEMBERS.join(", ")
                    ))
                })?;
                Wire::variant(id::EVENT, Wire::single(Wire::U64(number)))
            }
        })
    }

    /// `"NAME"`, or `{"name": "NAME", "args": [...]}`.
    fn function(
        &self,
        json: &'j Json,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<Wire<'j>, NamedError> {
        let def = self.enumeration("FnCall")?;
        let name = match json {
            Json::Str(_) => "Simple",
            _ => "Complex",
        };
        let variant = def
            .variant(name)
            .ok_or_else(|| self.contradiction("FnCall"))?;
        let payload = match json {
            Json::Str(name) => Wire::Str(name),
            _ => {
                let members = object(json, at)?;
                let scope = &scope.part_of_operand(Operand::FunctionArgument);
                Wire::Map(self.members(&variant.fields, members, at, scope)?)
            }
        };
        Ok(Wire::variant(variant.id, payload))
    }

    /// The refusal of a value that has no literal form in its place.
    pub(in crate::lower) fn no_literal(&self, json: &Json, at: &Place<'_>) -> NamedError {
        at.refuse(match json {
            Json::Object(_) => {
                "an object is no value here: expected a literal, a tag such as {\"$i64\": \
                 \"...\"} or one expression such as {\"$fn\": ...}"
                    .to_owned()
            }
            _ => format!("{} is no value here", json.kind()),
        })
    }

    /// The refusal of `5.0`, which some JSON readers take for the integer 5.
    pub(in crate::lower) fn ambiguous_number(&self, at: &Place<'_>) -> NamedError {
        at.refuse(
            "a whole number with a fraction or an exponent is ambiguous: write 5 for the \
             integer, {\"$f64\": \"5\"} for the float",
        )
    }
}
