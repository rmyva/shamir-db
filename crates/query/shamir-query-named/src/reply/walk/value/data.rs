//! The data of records (`DVal`), keyed by field ids: a port of `readRowDVal`
//! (`query-record.ts`) and of `value` (`name-reply.ts`).

use crate::json::Place;
use crate::reply::bytes::{Reader, Seen, Token};
use crate::reply::out::UserMap;
use crate::reply::walk::dictionary::Scope;
use crate::reply::walk::root::Walk;
use crate::NamedError;

/// Extension tag of a field name as a value (`ops/write/operand.rs`).
const REFLECTIVE_KEY: i8 = 2;

impl<'w> Walk<'w> {
    pub(in crate::reply::walk) fn data(
        &mut self,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'w>,
    ) -> Result<(), NamedError> {
        match reader.token(at)? {
            Token::Array(count) => {
                self.out.open_array(at)?;
                for index in 0..count {
                    self.data(reader, &at.index(index)?, scope)?;
                }
                self.out.close_array(at)
            }
            Token::Map(count) => self.fields_of(None, count, reader, at, scope),
            Token::Ext(REFLECTIVE_KEY, key) => self.reflective_key(key, at),
            scalar => self.out.scalar(&scalar, at),
        }
    }

    /// A value of a stored catalogue record, which has no field ids.
    pub(in crate::reply::walk) fn leaf(
        &mut self,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
    ) -> Result<(), NamedError> {
        match reader.token(at)? {
            Token::Array(count) => {
                self.out.open_array(at)?;
                for index in 0..count {
                    self.leaf(reader, &at.index(index)?)?;
                }
                self.out.close_array(at)
            }
            scalar => self.out.scalar(&scalar, at),
        }
    }

    /// `{name: value}` of the next `count` entries keyed by field ids. The
    /// record id, if there is one, stands first.
    pub(in crate::reply::walk) fn fields_of(
        &mut self,
        id: Option<&str>,
        count: usize,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'w>,
    ) -> Result<(), NamedError> {
        let map = &mut self.out.open_user_map(at)?;
        self.record_id(map, id, at)?;
        self.entries_of(map, count, reader, at, scope)?;
        self.out.close_user_map(map, at)
    }

    /// The entries themselves, into the map that is open.
    pub(super) fn entries_of(
        &mut self,
        map: &mut UserMap,
        count: usize,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'w>,
    ) -> Result<(), NamedError> {
        let mut seen = Seen::default();
        for _ in 0..count {
            let field = reader.field_key(at)?;
            seen.insert(field, at)?;
            let name = scope.dictionary.name(field, at)?;
            let here = &at.key(name)?;
            self.out.user_key(map, name, here)?;
            self.data(reader, here, scope)?;
        }
        Ok(())
    }

    /// The name of a field that is the value itself: `[scope slot, id]`. The
    /// TypeScript client hands on the two numbers, the Rust client the name.
    fn reflective_key(&mut self, key: &[u8], at: &Place<'_>) -> Result<(), NamedError> {
        let reader = &mut Reader::new(key);
        if reader.array_len(at)? != 2 {
            return Err(at.refuse("a field as a value is a scope and an id"));
        }
        let (slot, id) = (reader.number(at)?, reader.number(at)?);
        reader.finish(at)?;
        let plan = self.plan;
        let repo = plan.scope(slot).ok_or_else(|| {
            at.refuse(format!(
                "the reply names the scope {slot}, which the request has not"
            ))
        })?;
        let name = self.dictionary(repo).name(id, at)?;
        self.out.text(name, at)
    }
}
