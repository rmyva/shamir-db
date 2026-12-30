//! The `default` of a schema rule: a literal or an expression, in the form the
//! request writes it. The TypeScript client has no public form of an expression
//! here and hands on what its codec read.

use crate::json::Place;
use crate::reply::bytes::{Entries, Reader, Token};
use crate::reply::walk::dictionary::Scope;
use crate::reply::walk::root::Walk;
use crate::tables::Ty;
use crate::NamedError;

const PATH: Ty = Ty::Named("FieldTarget");
const FUNCTION: Ty = Ty::Named("FnCall");
const EXPRESSION: Ty = Ty::Named("FilterExpr");
const CHOICE: Ty = Ty::Named("Cond");
const VALUE: Ty = Ty::Named("FilterValue");

/// Marks what cannot be written.
const UNNAMED: &str = "$unnamed";

/// Variants of `FilterValue` (`read/filter/filter_value.rs`).
pub(crate) mod id {
    pub(crate) const NULL: u64 = 0;
    pub(crate) const BOOL: u64 = 1;
    pub(crate) const INT: u64 = 2;
    pub(crate) const FLOAT: u64 = 3;
    pub(crate) const BINARY: u64 = 4;
    pub(crate) const STRING: u64 = 5;
    pub(crate) const ARRAY: u64 = 6;
    pub(crate) const FIELD_REF: u64 = 7;
    pub(crate) const QUERY_REF: u64 = 8;
    pub(crate) const FN_CALL: u64 = 9;
    pub(crate) const EXPR: u64 = 10;
    pub(crate) const COND: u64 = 11;
    pub(crate) const PARAM: u64 = 12;
    pub(crate) const LITERAL_KEY: u64 = 13;
    pub(crate) const NAVIGATION: u64 = 14;
    pub(crate) const LITERAL_DOCUMENT: u64 = 15;
    pub(crate) const REACTIVE: u64 = 16;
}

impl<'w> Walk<'w> {
    pub(in crate::reply::walk) fn filter_value(
        &mut self,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'w>,
    ) -> Result<(), NamedError> {
        let number = match reader.token(at)? {
            Token::Uint(id::NULL) => return self.out.null(at),
            Token::Map(1) => reader.number(at)?,
            other => {
                return Err(at.refuse(format!(
                    "the reply has {} where a value of a rule belongs",
                    other.kind()
                )));
            }
        };
        match number {
            id::NULL => {
                reader.nil(at)?;
                self.out.null(at)
            }
            id::BOOL => self.out.boolean(reader.boolean(at)?, at),
            id::INT => self.out.signed(reader.signed(at)?, at),
            id::FLOAT => self.out.float(reader.float(at)?, at),
            id::BINARY => self.out.bytes(reader.bin(at)?, at),
            id::STRING => self.out.text(reader.text(at)?, at),
            id::ARRAY => {
                self.out.open_array(at)?;
                for index in 0..reader.array_len(at)? {
                    self.value(&VALUE, reader, &at.index(index)?, scope)?;
                }
                self.out.close_array(at)
            }
            id::FIELD_REF => self.expression("$ref", &PATH, reader, at, scope),
            id::FN_CALL => self.expression("$fn", &FUNCTION, reader, at, scope),
            id::EXPR => self.expression("$expr", &EXPRESSION, reader, at, scope),
            id::COND => self.expression("$cond", &CHOICE, reader, at, scope),
            id::LITERAL_DOCUMENT => self.document(reader, at, scope),
            _ => {
                reader.skip(at)?;
                self.unnamed(number, at)
            }
        }
    }

    /// An expression without a named form: references into a batch, and the keys
    /// and paths `has_key` and its like take. The request half refuses the mark,
    /// and the rest of the reply is still told.
    fn unnamed(&mut self, number: u64, at: &Place<'_>) -> Result<(), NamedError> {
        let what = match number {
            id::QUERY_REF => "query",
            id::PARAM => "param",
            id::LITERAL_KEY => "key",
            id::NAVIGATION => "path",
            id::REACTIVE => "event",
            _ => "expression",
        };
        self.out.open_object(at)?;
        self.out.key(UNNAMED, at)?;
        self.out.text(what, at)?;
        self.out.close_object(at)
    }

    /// `{key: body}` for `{0: body}`.
    fn expression(
        &mut self,
        key: &'static str,
        ty: &'static Ty,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'w>,
    ) -> Result<(), NamedError> {
        let here = &at.key(key)?;
        let mut entries = Entries::open(reader, at)?;
        entries.expect(0, reader, at)?;
        self.out.open_object(at)?;
        self.out.key(key, here)?;
        self.value(ty, reader, here, scope)?;
        self.out.close_object(at)?;
        entries.skip_rest(reader, at)
    }

    /// A document as a value. A map always has its tag here: in the place of an
    /// expression it would be read as one.
    fn document(
        &mut self,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'w>,
    ) -> Result<(), NamedError> {
        let mut entries = Entries::open(reader, at)?;
        entries.expect(0, reader, at)?;
        let mut document = *reader;
        if let Token::Map(count) = document.token(at)? {
            *reader = document;
            let map = &mut self.out.open_user_map(at)?;
            map.always_tagged();
            self.entries_of(map, count, reader, at, scope)?;
            self.out.close_user_map(map, at)?;
        } else {
            self.data(reader, at, scope)?;
        }
        entries.skip_rest(reader, at)
    }
}
