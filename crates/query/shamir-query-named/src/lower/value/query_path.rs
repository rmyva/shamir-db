//! `$query`: the path into the result of another operation, typed by what that
//! operation gives; a port of `query-path.ts`.

use shamir_query_types::wire::preflight::raw_cursor::MAX_REQUEST_VALUES;

use super::target::Level;
use crate::json::{clip, Json, Members, Place};
use crate::lower::batch::base_name;
use crate::lower::engine::text;
use crate::lower::scope::Scope;
use crate::lower::Lowering;
use crate::request::{Key, Wire};
use crate::{NamedError, NamedErrorKind};

/// Variants of `NavStep` (`read/core/query_ref.rs`).
pub(crate) mod step {
    pub(crate) const FIELD: u64 = 0;
    pub(crate) const INDEX: u64 = 1;
    pub(crate) const ALL: u64 = 2;
    pub(crate) const COUNT: u64 = 3;
    pub(crate) const COLUMN: u64 = 4;
    pub(crate) const IDENTITY: u64 = 5;
    pub(crate) const NESTED: u64 = 6;
}

/// A part of a path text.
#[derive(Clone, Copy)]
enum Token<'t> {
    All,
    Index(u64),
    Name(&'t str),
}

impl<'j> Lowering<'_, 'j> {
    /// `{0: slot, 1: steps}`.
    pub(super) fn query_ref(
        &self,
        alias: &'j Json,
        members: Members<'j>,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<Wire<'j>, NamedError> {
        let here = &at.key("$query")?;
        let alias = text(alias, here)?;
        let target = scope
            .body
            .and_then(|body| body.get(alias))
            .ok_or_else(|| here.refuse(format!("there is no operation {:?} here", clip(alias))))?;
        let at_path = &at.key("path")?;
        let steps = match members.get("path") {
            None | Some(Json::Null) => Vec::new(),
            Some(path) => self.steps(text(path, at_path)?, target.entry, at_path, scope)?,
        };
        Ok(Wire::Map(vec![
            (Key::Id(0), Wire::U64(target.slot)),
            (Key::Id(1), Wire::Array(steps)),
        ]))
    }

    fn steps(
        &self,
        path: &str,
        entry: &Json,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<Vec<Wire<'j>>, NamedError> {
        let mut target = self.target(entry, &Place::ROOT)?;
        let mut level = target.level;
        let mut steps = Vec::new();
        let mut rest = path;
        while !rest.is_empty() {
            let (token, after) = next_token(rest)
                .ok_or_else(|| at.refuse(format!("the path is malformed at {:?}", clip(rest))))?;
            rest = after;
            let step = match (token, level) {
                (Token::All | Token::Index(_), _) => {
                    level = match level {
                        Level::Turns => Level::Results,
                        Level::Records => Level::Row,
                        other => other,
                    };
                    match token {
                        Token::Index(index) => Wire::variant(step::INDEX, Wire::U64(index)),
                        _ => Wire::U64(step::ALL),
                    }
                }
                (Token::Name(name), Level::Results | Level::Turns) => {
                    let nested = target.nested.get(base_name(name)).cloned();
                    let (slot, nested) = nested.ok_or_else(|| {
                        at.refuse(format!("there is no nested operation {:?}", clip(name)))
                    })?;
                    target = nested;
                    level = target.level;
                    Wire::variant(step::NESTED, Wire::U64(slot))
                }
                (Token::Name("records"), Level::Records) => continue,
                (Token::Name(name), Level::Records | Level::Row | Level::Value) => {
                    let column = target.columns.get(name).filter(|_| level == Level::Row);
                    let step = match (column, level, name) {
                        (Some(slot), ..) => Wire::variant(step::COLUMN, Wire::U64(*slot)),
                        (None, Level::Records, "count") => Wire::U64(step::COUNT),
                        (None, Level::Row, "_id") => Wire::U64(step::IDENTITY),
                        _ => {
                            let id = self.field_id(&target.repo, name, at, scope)?;
                            Wire::variant(step::FIELD, Wire::U64(id))
                        }
                    };
                    level = Level::Value;
                    step
                }
            };
            self.count_step(&step, at)?;
            steps.push(step);
        }
        Ok(steps)
    }

    /// Count a step as the values it is on the wire. Neither the server nor the
    /// TypeScript client limits one path; what they limit is the request, and
    /// many paths hold as much as a long one.
    fn count_step(&self, step: &Wire<'_>, at: &Place<'_>) -> Result<(), NamedError> {
        // `{variant: number}` is a map, its key and its value.
        let values = if matches!(step, Wire::Map(_)) { 3 } else { 1 };
        let total = self.step_values.get() + values;
        if total > MAX_REQUEST_VALUES {
            return Err(at.fail(
                NamedErrorKind::Limit,
                format!(
                    "a request holds at most {MAX_REQUEST_VALUES} values, the steps of its \
                     paths included"
                ),
            ));
        }
        self.step_values.set(total);
        Ok(())
    }
}

/// `[]`, `[7]`, `name` or `.name`, and what follows it.
fn next_token(text: &str) -> Option<(Token<'_>, &str)> {
    if let Some(rest) = text.strip_prefix('[') {
        let (digits, rest) = rest.split_once(']')?;
        if digits.is_empty() {
            return Some((Token::All, rest));
        }
        if !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        return Some((Token::Index(digits.parse().ok()?), rest));
    }
    let text = text.strip_prefix('.').unwrap_or(text);
    let end = text.find(['.', '[', ']']).unwrap_or(text.len());
    if end == 0 {
        return None;
    }
    Some((Token::Name(&text[..end]), &text[end..]))
}
