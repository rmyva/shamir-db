//! One record of a result: a row of data or a typed reply
//! (`read/core/results/query_record.rs`).

use std::cell::RefCell;

use shamir_types::types::record_id::RecordId;

use crate::json::Place;
use crate::reply::bytes::{Entries, Reader, Seen, Token};
use crate::reply::ids::RECORD_ID;
use crate::reply::out::{UserMap, Writer};
use crate::reply::walk::dictionary::{Dictionary, Scope, Source};
use crate::reply::walk::root::Walk;
use crate::reply::{Labels, OpKind};
use crate::request::MAIN;
use crate::{NamedError, NamedErrorKind};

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

    /// The key of a stored record: the text its rows have as `_id`.
    pub(in crate::reply::walk) fn record_key(
        &mut self,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
    ) -> Result<(), NamedError> {
        let key = reader.bytes(at)?;
        match <[u8; 16]>::try_from(key.as_ref()) {
            Ok(id) => self.out.text(&RecordId(id).to_string(), at),
            Err(_) => self.out.bytes(&key, at),
        }
    }

    /// A stored record as it lies in the journal, which is how a row of data
    /// travels too. What is no record stays bytes.
    pub(in crate::reply::walk) fn packed_record(
        &mut self,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'w>,
    ) -> Result<(), NamedError> {
        let bytes = &reader.bytes(at)?;
        if self.is_record(bytes, at, scope) {
            self.full_row(None, &mut Reader::new(bytes), at, scope)
        } else {
            self.out.bytes(bytes, at)
        }
    }

    /// Whether the bytes are one map of fields: walked once without a text and
    /// without names. Only another form is no record, a limit is met again.
    fn is_record(&self, bytes: &[u8], at: &Place<'_>, scope: &Scope<'w>) -> bool {
        let unasked = RefCell::default();
        let names = Source::Wanted(&unasked);
        let mut probe = Walk {
            tables: self.tables,
            plan: self.plan,
            names,
            out: Writer::silent(),
        };
        let scope = &Scope {
            op: scope.op,
            dictionary: Dictionary::of(names, self.plan, MAIN),
        };
        let reader = &mut Reader::new(bytes);
        let read = probe
            .full_row(None, reader, at, scope)
            .and_then(|()| reader.finish(at));
        !matches!(read, Err(error) if error.kind == NamedErrorKind::Shape)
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
        // A column of that label takes the place of the record id.
        let id = match labels.record_id() {
            Some(slot) if has_slot(slot, count, *reader, at)? => None,
            _ => id,
        };
        let map = &mut self.out.open_user_map(at)?;
        self.record_id(map, id, at)?;
        let mut seen = Seen::default();
        for _ in 0..count {
            let slot = reader.number(at)?;
            seen.insert(slot, at)?;
            let label = labels.get(slot).ok_or_else(|| {
                at.refuse(format!("the reply has the unknown output slot {slot}"))
            })?;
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

fn has_slot(
    slot: u64,
    count: usize,
    mut reader: Reader<'_>,
    at: &Place<'_>,
) -> Result<bool, NamedError> {
    for _ in 0..count {
        if reader.number(at)? == slot {
            return Ok(true);
        }
        reader.skip(at)?;
    }
    Ok(false)
}
