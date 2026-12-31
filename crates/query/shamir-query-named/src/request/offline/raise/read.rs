//! Reads: labels for the slots of the output columns, and field paths. The way
//! back from `lower/read` and `lower/value/fields.rs`.

use std::rc::Rc;

use super::raising::{Raising, Scope};
use crate::json::{clip, Place};
use crate::reply::{Reader, Token};
use crate::tables::{Shape, Variant};
use crate::NamedError;

/// Targets of a field path that are no path (`read/core/field_path.rs`).
const OUTPUT: u64 = 0;
const IDENTITY: u64 = 1;

/// The label the Rust client gives a record id in the output. The server would
/// call it `field`.
const RECORD_ID: &str = "_id";

/// A column of the rows a read gives.
struct Column {
    label: String,
    /// Whether the text has to say the label.
    is_named: bool,
    /// The field it shows; `None` for a computed one.
    path: Option<Vec<Rc<str>>>,
    /// A grouping key that is not selected: it has no item and stays a field.
    is_key: bool,
}

/// The columns of one read, by their slots. `SELECT *` takes a slot and is none.
pub(super) struct Columns(Vec<Option<Column>>);

impl Columns {
    /// Whether the read gives whole records.
    pub(super) fn is_all(&self) -> bool {
        self.0.iter().any(Option::is_none)
    }

    fn get(&self, slot: u64) -> Option<&Column> {
        self.0.get(usize::try_from(slot).ok()?)?.as_ref()
    }

    pub(super) fn label(&self, slot: u64) -> Option<&str> {
        self.get(slot).map(|column| column.label.as_str())
    }

    pub(super) fn has_label(&self, label: &str) -> bool {
        self.0.iter().flatten().any(|column| column.label == label)
    }

    /// Whether the field `name` would be read as a column that is computed or
    /// shows another field (`ReadShape::output_of`).
    fn hides(&self, name: &str) -> bool {
        self.0.iter().flatten().any(|column| {
            let is_itself = matches!(column.path.as_deref(), Some([only]) if &**only == name);
            column.label == name && !column.is_key && !is_itself
        })
    }
}

impl Raising<'_> {
    pub(super) fn read_members(
        &mut self,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<(), NamedError> {
        let columns = &self.columns(*reader, scope.own.labels.as_deref(), scope.repo, at)?;
        let fields = self.fields("ReadQuery", at)?;
        self.each_member(fields, reader, at, |walk, field, reader| {
            let scope = &Scope {
                columns: Some(columns),
                outputs: matches!(field.name, "group_by" | "order_by"),
                ..*scope
            };
            walk.member(field, reader, at, scope)
        })
    }

    /// The columns of the read at the reader. `labels` are those its builder
    /// declared, one per item.
    pub(super) fn columns(
        &self,
        read: Reader<'_>,
        labels: Option<&[Option<String>]>,
        repo: &str,
        at: &Place<'_>,
    ) -> Result<Columns, NamedError> {
        let mut columns = Vec::new();
        let at_select = at.key("select")?;
        let at_items = at_select.key("items")?;
        let items = match self.part("ReadQuery", "select", read, at)? {
            Some(select) => self.part("Select", "items", select, at)?,
            None => None,
        };
        let mut items = items.ok_or_else(|| self.contradiction("a select", at))?;
        let kinds = self.enumeration("SelectItem", at)?;
        for index in 0..items.array_len(at)? {
            let here = &at_items.index(index)?;
            let mut item = items;
            items.skip(here)?;
            let kind = self.variant(kinds, &mut item, here)?;
            if kind.shape == Shape::Unit {
                columns.push(None);
                continue;
            }
            let labels = labels.ok_or_else(|| {
                here.refuse(
                    "the label of this column is not known here: register the query with \
                     `Batch::try_query`",
                )
            })?;
            let declared = labels.get(index).and_then(Option::as_deref);
            columns.push(Some(self.column(kind, item, declared, repo, here)?));
        }
        let Some(group) = self.part("ReadQuery", "group_by", read, at)? else {
            return Ok(Columns(columns));
        };
        let keys = self.part("GroupBy", "fields", group, at)?;
        let slots = self.part("GroupBy", "output_slots", group, at)?;
        if let (Some(mut keys), Some(mut slots)) = (keys, slots) {
            slots.array_len(at)?;
            for _ in 0..keys.array_len(at)? {
                let path = self.path(&mut keys, repo, at)?;
                // A key that is selected has the slot of its item.
                if slots.number(at)? == columns.len() as u64 {
                    columns.push(Some(Column {
                        label: path.last().map(ToString::to_string).unwrap_or_default(),
                        is_named: false,
                        path: Some(path),
                        is_key: true,
                    }));
                }
            }
        }
        Ok(Columns(columns))
    }

    /// The column of one select item, whose payload is at the reader.
    fn column(
        &self,
        kind: &'static Variant,
        item: Reader<'_>,
        declared: Option<&str>,
        repo: &str,
        at: &Place<'_>,
    ) -> Result<Column, NamedError> {
        let text = |name: &str| match self.part_of(&kind.fields, name, item, at)? {
            Some(mut value) => value.text(at),
            None => Err(self.contradiction(name, at)),
        };
        let mut path = None;
        // The label without an alias (`lower/read/shape.rs`, `default_label`).
        let default = match kind.name {
            "field" => {
                let mut shown = self
                    .part_of(&kind.fields, "path", item, at)?
                    .ok_or_else(|| self.contradiction("a column", at))?;
                let mut target = shown;
                match target.token(at)? {
                    Token::Array(_) => {
                        let names = self.path(&mut shown, repo, at)?;
                        let last = names.last().map(ToString::to_string);
                        path = Some(names);
                        last
                    }
                    _ if declared.is_none() => {
                        return Ok(Column {
                            label: RECORD_ID.to_owned(),
                            is_named: true,
                            path: None,
                            is_key: false,
                        });
                    }
                    _ => None,
                }
            }
            "count_all" => Some("count".to_owned()),
            "aggregate" => {
                let mut func = self
                    .part_of(&kind.fields, "func", item, at)?
                    .ok_or_else(|| self.contradiction("an aggregate", at))?;
                let func = self.variant(self.enumeration("AggFunc", at)?, &mut func, at)?;
                let label = self.with_field(func.name, kind, item, repo, at)?;
                Some(label.to_lowercase())
            }
            "aggregate_fn" => Some(self.with_field(text("name")?, kind, item, repo, at)?),
            "function" => Some(text("name")?.to_owned()),
            _ => Some("expr".to_owned()),
        };
        Ok(
            match declared.filter(|label| Some(*label) != default.as_deref()) {
                Some(label) => Column {
                    label: label.to_owned(),
                    is_named: true,
                    path,
                    is_key: false,
                },
                None => Column {
                    label: default.unwrap_or_default(),
                    is_named: false,
                    path,
                    is_key: false,
                },
            },
        )
    }

    /// `sum_address.zip` for an aggregate over a field.
    fn with_field(
        &self,
        name: &str,
        kind: &'static Variant,
        item: Reader<'_>,
        repo: &str,
        at: &Place<'_>,
    ) -> Result<String, NamedError> {
        let field = self.part_of(&kind.fields, "field", item, at)?;
        let mut field = field.ok_or_else(|| self.contradiction("an aggregate", at))?;
        Ok(match field.token(at)? {
            Token::Map(1) => {
                field.number(at)?;
                let path = self.path(&mut field, repo, at)?;
                format!("{name}_{}", path.join("."))
            }
            _ => name.to_owned(),
        })
    }

    /// The `alias` of a select item, where the server would give another label.
    pub(super) fn column_label(
        &mut self,
        member: &'static str,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<(), NamedError> {
        let slot = reader.number(at)?;
        if slot != scope.slot as u64 {
            return Err(at.refuse("the slot of a column is its position among the columns"));
        }
        let column = scope.columns.and_then(|columns| columns.get(slot));
        let column = column.ok_or_else(|| self.contradiction("a column", at))?;
        if column.is_named {
            self.out.key(member, at)?;
            self.out.text(&column.label, at)?;
        }
        Ok(())
    }

    /// The names of the ids of a path.
    fn path(
        &self,
        reader: &mut Reader<'_>,
        repo: &str,
        at: &Place<'_>,
    ) -> Result<Vec<Rc<str>>, NamedError> {
        let count = reader.array_len(at)?;
        (0..count)
            .map(|index| self.name(reader.number(at)?, repo, &at.index(index)?))
            .collect()
    }

    fn names(&mut self, path: &[Rc<str>], at: &Place<'_>) -> Result<(), NamedError> {
        self.out.open_array(at)?;
        for name in path {
            self.out.text(name, at)?;
        }
        self.out.close_array(at)
    }

    /// `["a", "b"]`.
    pub(super) fn id_path(
        &mut self,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<(), NamedError> {
        let path = self.path(reader, scope.repo, at)?;
        self.names(&path, at)
    }

    /// A path, the record id, or an output column where one can be named.
    pub(super) fn field_target(
        &mut self,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<(), NamedError> {
        let columns = scope.columns.filter(|_| scope.outputs);
        if let Token::Array(_) = reader.clone().token(at)? {
            let path = self.path(reader, scope.repo, at)?;
            if let ([name], Some(columns)) = (path.as_slice(), columns) {
                if columns.hides(name) {
                    return Err(at.refuse(format!(
                        "{:?} is the label of an output column here, and it would be read as \
                         that one: give the column another label, or name the column by its slot \
                         where it is meant",
                        clip(name)
                    )));
                }
            }
            return self.names(&path, at);
        }
        reader.map_len(at)?;
        match reader.number(at)? {
            IDENTITY => {
                reader.nil(at)?;
                self.identity(at)
            }
            OUTPUT => {
                let slot = reader.number(at)?;
                let column = columns.and_then(|columns| columns.get(slot));
                let column = column.ok_or_else(|| {
                    at.refuse("there is no output column in this slot, or it cannot be named here")
                })?;
                match &column.path {
                    Some(path) if column.is_key => self.names(path, at),
                    _ => self.names(&[Rc::from(column.label.as_str())], at),
                }
            }
            _ => Err(self.contradiction("a field", at)),
        }
    }

    /// One field name, or the record id.
    pub(super) fn field_name(
        &mut self,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<(), NamedError> {
        match reader.token(at)? {
            Token::Array(1) => {
                let name = self.name(reader.number(at)?, scope.repo, at)?;
                self.out.text(&name, at)
            }
            Token::Map(1) if reader.number(at)? == IDENTITY => {
                reader.nil(at)?;
                self.identity(at)
            }
            _ => Err(at.refuse("one field is named here, not a path into a field")),
        }
    }

    fn identity(&mut self, at: &Place<'_>) -> Result<(), NamedError> {
        self.out.open_object(at)?;
        self.out.key("identity", at)?;
        self.out.boolean(true, at)?;
        self.out.close_object(at)
    }

    /// The input of an aggregate: a path, or null for the whole row.
    pub(super) fn aggregate_field(
        &mut self,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<(), NamedError> {
        match reader.token(at)? {
            Token::Map(1) => {
                reader.number(at)?;
                self.id_path(reader, at, scope)
            }
            _ => self.out.null(at),
        }
    }
}
