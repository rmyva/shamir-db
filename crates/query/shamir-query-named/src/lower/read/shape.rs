//! The output columns of a read. The wire knows them by the ordinal of their
//! select item, the caller by a label; a port of `select-slots.ts`.

use std::borrow::Cow;

use shamir_collections::TMap;

use crate::json::{clip, Json, Members, Place};
use crate::NamedError;

/// A field path as the request spells it.
type Path<'j> = Vec<&'j str>;

/// The columns of one read, by their labels.
#[derive(Debug, Default)]
pub(in crate::lower) struct ReadShape<'j> {
    /// `SELECT *`: the rows are whole records.
    all: bool,
    /// Label -> slot of every column the rows of the reply can have.
    labels: TMap<Cow<'j, str>, u64>,
    /// The source field of each item; `None` for a computed one.
    sources: Vec<Option<Path<'j>>>,
    group_slots: Vec<u64>,
}

impl<'j> ReadShape<'j> {
    /// The columns of `query`. Two columns of one label are refused, grouping
    /// keys among them: the server fills both with one of the values. So is `*`
    /// beside a column, as in the decoder.
    pub(super) fn of(query: Members<'j>, at: &Place<'_>) -> Result<Self, NamedError> {
        let mut shape = Self::default();
        let items = query
            .get("select")
            .and_then(|select| select.get("items"))
            .and_then(Json::as_array);
        match items {
            Some(items) => shape.add_items(items, at)?,
            // The default of the codec: one item, everything.
            None => {
                shape.all = true;
                shape.sources.push(None);
            }
        }
        shape.add_group_keys(query, at)?;
        Ok(shape)
    }

    fn add_items(&mut self, items: &'j [Json], at: &Place<'_>) -> Result<(), NamedError> {
        let kind_of = |item: &'j Json| item.get("type").and_then(Json::as_str);
        let refuse = |index: usize, message: String| -> Result<(), NamedError> {
            let select = at.key("select")?;
            let items = select.key("items")?;
            Err(items.index(index)?.refuse(message))
        };
        let star = items.iter().position(|item| kind_of(item) == Some("all"));
        self.all = star.is_some();
        if let (Some(index), true) = (star, items.len() > 1) {
            let message = "\"all\" is the whole record and stands alone, without other columns";
            return refuse(index, message.to_owned());
        }
        for (index, item) in items.iter().enumerate() {
            let kind = kind_of(item);
            let source = item.get("path").filter(|_| kind == Some("field"));
            self.sources.push(source.and_then(path_of));
            // What is not an item of the tables is refused by the walk.
            let Some(kind) = kind.filter(|_| !self.all) else {
                continue;
            };
            let label = match item.get("alias").and_then(Json::as_str) {
                Some(alias) => Cow::Borrowed(alias),
                None => default_label(kind, item),
            };
            if self.labels.contains_key(&label) {
                return refuse(
                    index,
                    format!(
                        "two columns have the label {:?}: give one an alias",
                        clip(&label)
                    ),
                );
            }
            self.labels.insert(label, index as u64);
        }
        Ok(())
    }

    /// A grouping key takes the slot of the item that selects it, or the next
    /// free one. Its label is the last part of its path.
    fn add_group_keys(&mut self, query: Members<'j>, at: &Place<'_>) -> Result<(), NamedError> {
        let keys = query
            .get("group_by")
            .and_then(|group| group.get("fields"))
            .and_then(Json::as_array)
            .unwrap_or_default();
        if keys.is_empty() {
            return Ok(());
        }
        let mut selected: TMap<&[&str], u64> = TMap::default();
        for (source, slot) in self.sources.iter().zip(0..) {
            if let Some(source) = source {
                selected.entry(source.as_slice()).or_insert(slot);
            }
        }
        let mut next = self.sources.len() as u64;
        for (index, path) in keys.iter().map(path_of).enumerate() {
            let reused = path
                .as_ref()
                .and_then(|path| selected.get(path.as_slice()).copied());
            if let Some(slot) = reused {
                self.group_slots.push(slot);
                continue;
            }
            self.group_slots.push(next);
            if let Some(label) = path.and_then(|path| path.last().copied()) {
                if self.labels.contains_key(label) {
                    let group = at.key("group_by")?;
                    let fields = group.key("fields")?;
                    return Err(fields.index(index)?.refuse(format!(
                        "another column has the label of this key, {:?}: select the key as a \
                         field, with an alias where another column has its name",
                        clip(label)
                    )));
                }
                self.labels.insert(Cow::Borrowed(label), next);
            }
            next += 1;
        }
        Ok(())
    }

    pub(super) fn is_all(&self) -> bool {
        self.all
    }

    /// The slots of the grouping keys, in their order.
    pub(in crate::lower) fn group_slots(&self) -> &[u64] {
        &self.group_slots
    }

    /// The slot of a column that is computed or renamed. A plain field is
    /// addressed as the field it is.
    pub(in crate::lower) fn output_of(&self, field: &Json) -> Option<u64> {
        let path = path_of(field).filter(|path| path.len() == 1 && !self.all)?;
        let slot = *self.labels.get(*path.first()?)?;
        // Beyond the items are the grouping keys, which are fields.
        let source = self.sources.get(usize::try_from(slot).ok()?)?;
        (*source != Some(path)).then_some(slot)
    }

    /// The label of every column of the reply; `None` for `SELECT *`.
    pub(in crate::lower) fn reply_columns(
        query: Members<'j>,
        at: &Place<'_>,
    ) -> Result<Option<Vec<(u64, String)>>, NamedError> {
        let shape = Self::of(query, at)?;
        let columns = shape.labels.into_iter();
        let columns = columns.map(|(label, slot)| (slot, label.into_owned()));
        Ok((!shape.all).then(|| columns.collect()))
    }

    /// The columns a `$query` can name in the rows of `entry`; none when it is
    /// no read or gives whole records.
    pub(in crate::lower) fn columns_of(entry: &'j Json) -> TMap<String, u64> {
        // The labels are checked where the read itself is lowered.
        let shape = entry
            .members()
            .filter(|members| members.get("from").is_some())
            .and_then(|members| Self::of(members, &Place::ROOT).ok());
        match shape {
            Some(shape) if !shape.all => shape
                .labels
                .into_iter()
                .map(|(label, slot)| (label.into_owned(), slot))
                .collect(),
            _ => TMap::default(),
        }
    }
}

/// A field path of names: `"a"` or `["a", "b"]`.
fn path_of(json: &Json) -> Option<Path<'_>> {
    match json {
        Json::Str(name) => Some(vec![name]),
        Json::Array(parts) if !parts.is_empty() => parts.iter().map(Json::as_str).collect(),
        _ => None,
    }
}

/// The label the server gives an item without an alias (`defaultLabel`).
fn default_label<'j>(kind: &str, item: &'j Json) -> Cow<'j, str> {
    let text = |name: &str| item.get(name).and_then(Json::as_str).unwrap_or_default();
    let with_field = |name: &str| match item.get("field").and_then(path_of) {
        Some(path) => format!("{name}_{}", path.join(".")),
        None => name.to_owned(),
    };
    match kind {
        "field" => {
            let path = item.get("path").and_then(path_of).unwrap_or_default();
            Cow::Borrowed(path.last().copied().unwrap_or("field"))
        }
        "count_all" => Cow::Borrowed("count"),
        "aggregate" => Cow::Owned(with_field(text("func")).to_lowercase()),
        "aggregate_fn" => Cow::Owned(with_field(text("name"))),
        "function" => Cow::Borrowed(text("name")),
        _ => Cow::Borrowed("expr"),
    }
}
