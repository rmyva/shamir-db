//! One record of a result: a row of data or a typed reply
//! (`read/core/results/query_record.rs`).

use shamir_collections::TFxMap;

use crate::json::Place;
use crate::reply::bytes::{Entries, Reader, Seen, Token};
use crate::reply::ids::RECORD_ID;
use crate::reply::out::UserMap;
use crate::reply::walk::dictionary::Scope;
use crate::reply::walk::root::Walk;
use crate::reply::{Labels, OpKind};
use crate::NamedError;

/// Numbers of the rows of data; the typed replies have the others.
const FULL: u64 = 22;
const PROJECTION: u64 = 23;
const RESULT: u64 = 24;

impl<'w> Walk<'w> {
    pub(in crate::reply::walk) fn query_record(
        &mut self,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'w>,
    ) -> Result<(), NamedError> {
        let op = self.answered(scope, at)?;
        match reader.token(at)? {
            Token::Map(1) => {}
            other => {
                return Err(at.refuse(format!(
                    "the reply has {} where a map with one entry, a record, belongs",
                    other.kind()
                )));
            }
        }
        let kind = reader.number(at)?;
        if !(FULL..=RESULT).contains(&kind) {
            return self.typed_reply(kind, reader, at, scope);
        }
        let (mut value, id) = row(reader, at)?;
        let value = &mut value;
        match (kind, &op.kind) {
            (FULL, _) => {
                let bytes = value.bin(at)?;
                let fields = &mut Reader::new(bytes);
                self.full_row(id, fields, at, scope)?;
                fields.finish(at)
            }
            (PROJECTION, OpKind::Read(Some(labels))) => {
                self.projected_row(id, labels, value, at, scope)
            }
            (PROJECTION, _) => {
                Err(at.refuse("the reply has output columns, and the request names none"))
            }
            _ => self.result_row(value, at, scope),
        }
    }

    /// A whole record: `{_id, field: value}`.
    fn full_row(
        &mut self,
        id: Option<&str>,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'w>,
    ) -> Result<(), NamedError> {
        let count = reader.map_len(at)?;
        // A field of that name takes the place of the record id.
        let id = match scope.dictionary.record_id() {
            Some(field) if self.has_field(field, count, *reader, at)? => None,
            _ => id,
        };
        self.fields_of(id, count, reader, at, scope)
    }

    fn has_field(
        &self,
        field: u64,
        count: usize,
        mut reader: Reader<'_>,
        at: &Place<'_>,
    ) -> Result<bool, NamedError> {
        for _ in 0..count {
            if self.field_key(&mut reader, at)? == field {
                return Ok(true);
            }
            reader.skip(at)?;
        }
        Ok(false)
    }

    /// The columns of a projection: `{_id, label: value}`.
    fn projected_row(
        &mut self,
        id: Option<&str>,
        labels: &'w Labels,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'w>,
    ) -> Result<(), NamedError> {
        let count = reader.map_len(at)?;
        let taken = match labels.overlapping() {
            true => Some(last_of_each(labels, count, *reader, at)?),
            false => None,
        };
        let id = id.filter(|_| {
            !taken
                .as_ref()
                .is_some_and(|taken| taken.contains_key(RECORD_ID))
        });
        let map = &mut self.out.open_user_map(at)?;
        self.record_id(map, id, at)?;
        let mut seen = Seen::default();
        for _ in 0..count {
            let slot = reader.number(at)?;
            seen.insert(slot, at)?;
            let label = label(labels, slot, at)?;
            if taken
                .as_ref()
                .is_some_and(|taken| taken.get(label) != Some(&slot))
            {
                reader.skip(at)?;
                continue;
            }
            let here = &at.key(label)?;
            self.out.user_key(map, label, here)?;
            self.data(reader, here, scope)?;
        }
        self.out.close_user_map(map, at)
    }

    pub(in crate::reply::walk) fn record_id(
        &mut self,
        map: &mut UserMap,
        id: Option<&str>,
        at: &Place<'_>,
    ) -> Result<(), NamedError> {
        match id {
            None => Ok(()),
            Some(id) => {
                self.out.user_key(map, RECORD_ID, at)?;
                self.out.text(id, at)
            }
        }
    }
}

/// `{0: value, 1: id}`: the value is read after the id, which comes last on
/// the wire and first in the record.
fn row<'b>(
    reader: &mut Reader<'b>,
    at: &Place<'_>,
) -> Result<(Reader<'b>, Option<&'b str>), NamedError> {
    let mut entries = Entries::open(reader, at)?;
    let (mut value, mut id) = (None, None);
    while let Some(number) = entries.next(reader, at)? {
        match number {
            0 => {
                value = Some(*reader);
                reader.skip(at)?;
            }
            1 => id = Some(reader.text(at)?),
            _ => reader.skip(at)?,
        }
    }
    let value = value.ok_or_else(|| at.refuse("the reply has a row without its value"))?;
    Ok((value, id))
}

/// The slot that keeps each label of a row: the last one, as in the client.
fn last_of_each<'l>(
    labels: &'l Labels,
    count: usize,
    mut reader: Reader<'_>,
    at: &Place<'_>,
) -> Result<TFxMap<&'l str, u64>, NamedError> {
    let mut last = TFxMap::default();
    for _ in 0..count {
        let slot = reader.number(at)?;
        last.insert(label(labels, slot, at)?, slot);
        reader.skip(at)?;
    }
    Ok(last)
}

fn label<'l>(labels: &'l Labels, slot: u64, at: &Place<'_>) -> Result<&'l str, NamedError> {
    labels
        .get(slot)
        .ok_or_else(|| at.refuse(format!("the reply has the unknown output slot {slot}")))
}
