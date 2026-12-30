//! `$query`: the steps into the result of another operation as the path of the
//! named form. The way back from `lower/value/query_path.rs`, which types each
//! step by what the operation gives.

use shamir_query_builder::batch::offline::EntryNames;

use super::batch::Body;
use super::raising::{Raising, Scope};
use super::read::Columns;
use crate::json::{clip, Place};
use crate::lower::{nav_step, Level};
use crate::reply::{Entries, Reader, Token};
use crate::request::MAIN;
use crate::tables::Ty;
use crate::NamedError;

/// What a path is read by.
struct Target<'t> {
    level: Level,
    /// The repository its field names belong to.
    repo: &'t str,
    columns: Option<Columns>,
    /// The operations of its body.
    body: Option<Body<'t>>,
}

impl Target<'_> {
    fn has_column(&self, label: &str) -> bool {
        let columns = self.columns.as_ref();
        columns.is_some_and(|columns| columns.has_label(label))
    }

    /// What the field `name` would be read as at this level, if not as itself.
    fn mistaken(&self, name: &str, level: Level) -> Option<&'static str> {
        match level {
            Level::Row if self.has_column(name) => {
                Some("an output column of that read: name the column by its slot")
            }
            Level::Row if name == "_id" => Some("the record id"),
            Level::Records if name == "count" => Some("the number of records"),
            Level::Records if name == "records" => Some("the records themselves"),
            Level::Results | Level::Turns => Some("an operation of the nested batch"),
            _ => None,
        }
    }
}

impl Raising<'_> {
    /// `{"$query": alias, "path": text}` for `{0: slot, 1: steps}`.
    pub(super) fn query_ref(
        &mut self,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<(), NamedError> {
        let here = &at.key("$query")?;
        let mut entries = Entries::open(reader, at)?;
        entries.expect(0, reader, at)?;
        let slot = reader.number(at)?;
        let body = scope
            .body
            .ok_or_else(|| here.refuse("there is no batch around this reference"))?;
        let (names, entry) = body.operation(slot, here)?;
        entries.expect(1, reader, at)?;
        let at_path = &at.key("path")?;
        let path = self.steps(names, entry, reader, at_path)?;
        self.out.open_object(at)?;
        self.out.key("$query", here)?;
        self.out.text(&names.alias, here)?;
        if !path.is_empty() {
            self.out.key("path", at_path)?;
            self.out.text(&path, at_path)?;
        }
        self.out.close_object(at)
    }

    fn steps<'t>(
        &self,
        names: &'t EntryNames,
        entry: Reader<'t>,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
    ) -> Result<String, NamedError> {
        let mut target = self.target(names, entry, at)?;
        let mut level = target.level;
        let mut path = String::new();
        for _ in 0..reader.array_len(at)? {
            match (reader.token(at)?, level) {
                (Token::Uint(nav_step::ALL), _) => {
                    path.push_str("[]");
                    level = element(level);
                    continue;
                }
                (Token::Uint(nav_step::COUNT), Level::Records) => push(&mut path, "count", at)?,
                (Token::Uint(nav_step::IDENTITY), Level::Row) if !target.has_column("_id") => {
                    push(&mut path, "_id", at)?;
                }
                (Token::Map(1), _) => match (reader.number(at)?, level) {
                    (nav_step::INDEX, _) => {
                        // One that counts from the end is negative.
                        let Token::Uint(index) = reader.token(at)? else {
                            return Err(at.refuse(MISPLACED));
                        };
                        path.push_str(&format!("[{index}]"));
                        level = element(level);
                        continue;
                    }
                    (nav_step::FIELD, _) => {
                        let name = self.name(reader.number(at)?, target.repo, at)?;
                        if let Some(other) = target.mistaken(&name, level) {
                            return Err(at.refuse(format!(
                                "the field {:?} would be read here as {other}",
                                clip(&name)
                            )));
                        }
                        push(&mut path, &name, at)?;
                    }
                    (nav_step::COLUMN, Level::Row) => {
                        let slot = reader.number(at)?;
                        let columns = target.columns.as_ref();
                        let label = columns.and_then(|columns| columns.label(slot));
                        let label = label.ok_or_else(|| {
                            at.refuse(format!("that read has no output column in slot {slot}"))
                        })?;
                        push(&mut path, label, at)?;
                    }
                    (nav_step::NESTED, Level::Results | Level::Turns) => {
                        let slot = reader.number(at)?;
                        let body = target.body.as_ref();
                        let body = body.ok_or_else(|| self.contradiction("a nested batch", at))?;
                        let (names, entry) = body.operation(slot, at)?;
                        push(&mut path, &names.alias, at)?;
                        target = self.target(names, entry, at)?;
                        level = target.level;
                        continue;
                    }
                    _ => return Err(at.refuse(MISPLACED)),
                },
                _ => return Err(at.refuse(MISPLACED)),
            }
            level = Level::Value;
        }
        Ok(path)
    }

    /// What the operation of `entry` gives (`Lowering::read_target`).
    fn target<'t>(
        &self,
        names: &'t EntryNames,
        entry: Reader<'t>,
        at: &Place<'_>,
    ) -> Result<Target<'t>, NamedError> {
        let op = self.part("QueryEntry", "op", entry, at)?;
        let mut op = op.ok_or_else(|| self.contradiction("an entry", at))?;
        let variant = self.variant(self.enumeration("BatchOp", at)?, &mut op, at)?;
        let (level, batch) = match variant.name {
            "batch" => (
                Level::Results,
                self.part("SubBatchOp", variant.name, op, at)?,
            ),
            "for_each" => (Level::Turns, self.part("ForEachOp", variant.name, op, at)?),
            "call" => (Level::Value, None),
            _ => (Level::Records, None),
        };
        let repo = match variant.fields.first().map(|field| &field.ty) {
            Some(Ty::Named(name)) => self.repository_of(name, op, at)?,
            _ => None,
        };
        let repo = repo.unwrap_or(MAIN);
        let columns = match variant.name {
            "from" => Some(self.columns(op, names.labels.as_deref(), repo, at)?),
            _ => None,
        };
        let body = match batch {
            Some(batch) => Some(self.body(names.body.as_ref(), batch, at)?),
            None => None,
        };
        Ok(Target {
            level,
            repo,
            columns,
            body,
        })
    }
}

const MISPLACED: &str = "the path of the named form has no such step here";

/// The level after `[]` or `[n]`.
fn element(level: Level) -> Level {
    match level {
        Level::Turns => Level::Results,
        Level::Records => Level::Row,
        other => other,
    }
}

/// Append a name; a path has no escapes.
fn push(path: &mut String, name: &str, at: &Place<'_>) -> Result<(), NamedError> {
    if name.is_empty() || name.contains(['.', '[', ']']) {
        return Err(at.refuse(format!(
            "{:?} cannot stand in a path, which has a meaning of its own for `.`, `[` and `]`",
            clip(name)
        )));
    }
    if !path.is_empty() {
        path.push('.');
    }
    path.push_str(name);
    Ok(())
}
