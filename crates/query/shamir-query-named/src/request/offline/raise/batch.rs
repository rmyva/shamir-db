//! Batches: aliases for slots, and each operation flat beside the members of its
//! entry. The way back from `lower/batch`.

use shamir_query_builder::batch::offline::{BodyNames, EntryNames};

use super::raising::{Raising, Scope};
use crate::json::Place;
use crate::reply::Reader;
use crate::tables::Ty;
use crate::NamedError;

const VALUE: Ty = Ty::Named("FilterValue");

const NO_ALIASES: &str = "the aliases of this batch are not known here: fill it with \
     `OfflineNames::batch`, and put it into another one with `sub_batch` or `for_each`";

/// The operations of one body, by their slots.
pub(super) struct Body<'s> {
    names: &'s [EntryNames],
    entries: Vec<Reader<'s>>,
}

impl<'s> Body<'s> {
    /// An operation and its entry.
    pub(super) fn operation(
        &self,
        slot: u64,
        at: &Place<'_>,
    ) -> Result<(&'s EntryNames, Reader<'s>), NamedError> {
        let slot = usize::try_from(slot).ok();
        let found = slot.and_then(|slot| Some((self.names.get(slot)?, *self.entries.get(slot)?)));
        found.ok_or_else(|| at.refuse("there is no operation in this slot of the batch"))
    }
}

impl Raising<'_> {
    /// The operations of the batch at the reader.
    pub(super) fn body<'s>(
        &self,
        names: Option<&'s BodyNames>,
        batch: Reader<'s>,
        at: &Place<'_>,
    ) -> Result<Body<'s>, NamedError> {
        let names = names.ok_or_else(|| at.refuse(NO_ALIASES))?;
        let mut entries = Vec::with_capacity(names.entries.len());
        if let Some(mut queries) = self.part("BatchRequest", "queries", batch, at)? {
            for slot in 0..queries.map_len(at)? {
                if queries.number(at)? != slot as u64 {
                    return Err(self.contradiction("the slots of a batch", at));
                }
                entries.push(queries);
                queries.skip(at)?;
            }
        }
        if entries.len() != names.entries.len() {
            return Err(self.contradiction("the operations of a batch", at));
        }
        Ok(Body {
            names: &names.entries,
            entries,
        })
    }

    pub(super) fn batch_members(
        &mut self,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<(), NamedError> {
        let names = scope.own.body.as_ref();
        let body = self.body(names, *reader, at)?;
        if let Some(name) = names.and_then(|names| names.name.as_deref()) {
            self.out.key("name", at)?;
            self.out.text(name, &at.key("name")?)?;
        }
        let scope = &Scope {
            body: Some(&body),
            ..*scope
        };
        self.members(self.fields("BatchRequest", at)?, reader, at, scope)
    }

    pub(super) fn queries(
        &mut self,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<(), NamedError> {
        self.out.open_object(at)?;
        for _ in 0..reader.map_len(at)? {
            let names = self.sibling(reader, at, scope)?;
            let here = &at.key(&names.alias)?;
            self.out.key(&names.alias, here)?;
            self.entry(names, reader, here, scope)?;
        }
        self.out.close_object(at)
    }

    fn entry(
        &mut self,
        names: &EntryNames,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<(), NamedError> {
        // `when` belongs to the repository of the operation as well.
        let operations = self.enumeration("BatchOp", at)?;
        let op = self.part("QueryEntry", "op", *reader, at)?;
        let mut op = op.ok_or_else(|| self.contradiction("an entry", at))?;
        let variant = self.variant(operations, &mut op, at)?;
        let repo = match variant.fields.first().map(|field| &field.ty) {
            Some(Ty::Named(name)) => self.repository_of(name, op, at)?,
            _ => None,
        };
        let scope = &Scope {
            repo: repo.unwrap_or(scope.repo),
            own: names,
            confirms: true,
            ..*scope
        };
        self.out.open_object(at)?;
        let fields = self.fields("QueryEntry", at)?;
        self.each_member(fields, reader, at, |walk, field, reader| {
            if field.name == "op" {
                walk.operation(reader, at, scope)
            } else {
                walk.member(field, reader, at, scope)
            }
        })?;
        self.out.close_object(at)
    }

    /// The operation, into the object of its entry.
    fn operation(
        &mut self,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<(), NamedError> {
        let variant = self.variant(self.enumeration("BatchOp", at)?, reader, at)?;
        let here = &at.key(variant.name)?;
        let field = variant.fields.first();
        let field = field.ok_or_else(|| self.contradiction(variant.name, at))?;
        match field.ty {
            Ty::Named(name) if self.tables.has_members(name) => {
                if !self.tables.declares(name, variant.name) {
                    self.out.key(variant.name, here)?;
                    self.out.boolean(true, here)?;
                }
                self.flattened(name, reader, at, scope)
            }
            // A bare handle.
            _ => {
                self.out.key(variant.name, here)?;
                self.value(&field.ty, reader, here, scope)
            }
        }
    }

    /// An operation of the same body, by its slot.
    fn sibling<'s>(
        &self,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'s>,
    ) -> Result<&'s EntryNames, NamedError> {
        let slot = reader.number(at)?;
        let body = scope.body.ok_or_else(|| at.refuse(NO_ALIASES))?;
        Ok(body.operation(slot, at)?.0)
    }

    pub(super) fn op_alias(
        &mut self,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<(), NamedError> {
        let names = self.sibling(reader, at, scope)?;
        self.out.text(&names.alias, at)
    }

    /// `{slot: value}` as `{binding: value}`.
    pub(super) fn bindings(
        &mut self,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<(), NamedError> {
        self.out.open_object(at)?;
        for _ in 0..reader.map_len(at)? {
            let name = binding_name(reader.number(at)?);
            let here = &at.key(&name)?;
            self.out.key(&name, here)?;
            self.value(&VALUE, reader, here, scope)?;
        }
        self.out.close_object(at)
    }

    pub(super) fn binding(
        &mut self,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
    ) -> Result<(), NamedError> {
        self.out.text(&binding_name(reader.number(at)?), at)
    }
}

/// The Rust builders number the bindings of a body, and a name cannot be a
/// number.
fn binding_name(slot: u64) -> String {
    format!("p{slot}")
}
