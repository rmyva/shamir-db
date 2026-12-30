//! `$query`: the path into the result of another operation, typed by what that
//! operation gives; a port of `query-path.ts`.

use std::rc::Rc;

use shamir_collections::TMap;
use shamir_query_types::batch::BatchLimits;

use crate::json::{clip, Json, Members, Place};
use crate::lower::engine::text;
use crate::lower::read::ReadShape;
use crate::lower::scope::Scope;
use crate::lower::Lowering;
use crate::request::{repository_of, Key, Wire, MAIN};
use crate::NamedError;

/// Variants of `NavStep` (`read/core/query_ref.rs`).
mod step {
    pub(super) const FIELD: u64 = 0;
    pub(super) const INDEX: u64 = 1;
    pub(super) const ALL: u64 = 2;
    pub(super) const COUNT: u64 = 3;
    pub(super) const COLUMN: u64 = 4;
    pub(super) const IDENTITY: u64 = 5;
    pub(super) const NESTED: u64 = 6;
}

/// What the path has reached.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Level {
    /// The results of a nested body, by alias.
    Results,
    /// One such set of results per turn of a loop.
    Turns,
    Records,
    Row,
    Value,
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
        let mut entry = entry;
        let mut level = level_of(entry);
        let mut steps = Vec::new();
        let mut rest = path;
        while !rest.is_empty() {
            let (token, after) = next_token(rest)
                .ok_or_else(|| at.refuse(format!("the path is malformed at {:?}", clip(rest))))?;
            rest = after;
            let name = match token {
                Token::Name(name) => name,
                Token::All | Token::Index(_) => {
                    steps.push(match token {
                        Token::Index(index) => Wire::variant(step::INDEX, Wire::U64(index)),
                        _ => Wire::U64(step::ALL),
                    });
                    level = match level {
                        Level::Turns => Level::Results,
                        Level::Records => Level::Row,
                        other => other,
                    };
                    continue;
                }
            };
            let column = match level {
                Level::Row => self.columns(entry).get(name).copied(),
                _ => None,
            };
            match (level, name) {
                (Level::Results | Level::Turns, _) => {
                    let (slot, nested) = nested_entry(entry, name).ok_or_else(|| {
                        at.refuse(format!("there is no nested operation {:?}", clip(name)))
                    })?;
                    steps.push(Wire::variant(step::NESTED, Wire::U64(slot)));
                    entry = nested;
                    level = level_of(entry);
                }
                (Level::Records, "records") => {}
                (Level::Records, "count") => {
                    steps.push(Wire::U64(step::COUNT));
                    level = Level::Value;
                }
                _ => {
                    steps.push(match (column, level, name) {
                        (Some(slot), ..) => Wire::variant(step::COLUMN, Wire::U64(slot)),
                        (None, Level::Row, "_id") => Wire::U64(step::IDENTITY),
                        _ => {
                            let repo = entry.members().and_then(repository_of).unwrap_or(MAIN);
                            let id = self.field_id(repo, name, at, scope)?;
                            Wire::variant(step::FIELD, Wire::U64(id))
                        }
                    });
                    level = Level::Value;
                }
            }
        }
        Ok(steps)
    }

    /// The output columns of a read, worked out once per entry.
    fn columns(&self, entry: &Json) -> Rc<TMap<String, u64>> {
        let address = std::ptr::from_ref(entry) as usize;
        if let Some(known) = self.columns.borrow().get(&address) {
            return Rc::clone(known);
        }
        let columns = Rc::new(ReadShape::columns_of(entry));
        self.columns
            .borrow_mut()
            .insert(address, Rc::clone(&columns));
        columns
    }
}

/// What an operation gives (`targetOf`).
fn level_of(entry: &Json) -> Level {
    if body_of(entry).is_some() {
        if entry.get("batch").is_some() {
            Level::Results
        } else {
            Level::Turns
        }
    } else if entry.get("call").is_some() {
        Level::Value
    } else {
        Level::Records
    }
}

fn body_of(entry: &Json) -> Option<Members<'_>> {
    let body = entry.get("batch").or_else(|| entry.get("for_each"))?;
    body.get("queries")?.members()
}

/// The slot and the entry of an alias of a nested body.
fn nested_entry<'e>(entry: &'e Json, name: &str) -> Option<(u64, &'e Json)> {
    let base = |name: &'e str| name.strip_prefix('@').unwrap_or(name);
    let wanted = name.strip_prefix('@').unwrap_or(name);
    body_of(entry)?
        .iter()
        .take(BatchLimits::CEILING.max_queries)
        .zip(0..)
        .find_map(|((alias, entry), slot)| (base(alias) == wanted).then_some((slot, entry)))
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
