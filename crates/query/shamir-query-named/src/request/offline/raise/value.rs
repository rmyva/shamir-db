//! The data of records and the values of filters, literals and expressions. The
//! way back from `lower/value/data.rs` and `lower/value/filter_value.rs`.

use super::raising::{Raising, Scope};
use crate::json::{clip, Place, MAX_SAFE_INTEGER};
use crate::lower::{EVENT_MEMBERS, EXPRESSIONS};
use crate::reply::{value_id as id, Entries, Reader, Token};
use crate::request::OPERAND_TAG;
use crate::tables::Ty;
use crate::NamedError;

const PATH: Ty = Ty::Named("FieldTarget");
const FUNCTION: Ty = Ty::Named("FnCall");
const EXPRESSION: Ty = Ty::Named("FilterExpr");
const CHOICE: Ty = Ty::Named("Cond");
const BINDING: Ty = Ty::Named("BindingSlot");

impl Raising<'_> {
    pub(super) fn filter_value(
        &mut self,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<(), NamedError> {
        // A value never names an output column.
        let scope = &Scope {
            outputs: false,
            ..*scope
        };
        let number = match reader.token(at)? {
            Token::Uint(id::NULL) => return self.out.null(at),
            Token::Map(1) => reader.number(at)?,
            _ => return Err(self.contradiction("a value", at)),
        };
        match number {
            id::BOOL => self.out.boolean(reader.boolean(at)?, at),
            id::INT => self.out.signed(reader.signed(at)?, at),
            id::FLOAT => self.out.float(reader.float(at)?, at),
            id::BINARY => self.out.bytes(reader.bin(at)?, at),
            id::STRING => self.out.text(reader.text(at)?, at),
            id::ARRAY => {
                self.out.open_array(at)?;
                for index in 0..reader.array_len(at)? {
                    self.filter_value(reader, &at.index(index)?, scope)?;
                }
                self.out.close_array(at)
            }
            id::FIELD_REF => self.expression("$ref", &PATH, reader, at, scope),
            id::QUERY_REF => self.query_ref(reader, at, scope),
            id::FN_CALL => self.expression("$fn", &FUNCTION, reader, at, scope),
            id::EXPR => self.expression("$expr", &EXPRESSION, reader, at, scope),
            id::COND => self.expression("$cond", &CHOICE, reader, at, scope),
            id::PARAM => self.expression("$param", &BINDING, reader, at, scope),
            id::REACTIVE => self.event(reader, at),
            id::LITERAL_KEY | id::NAVIGATION | id::LITERAL_DOCUMENT => Err(at.refuse(
                "a key, a path or a document as an argument, which `has_key`, `get_path` and \
                 their like take, has no named form",
            )),
            _ => Err(self.contradiction("a value", at)),
        }
    }

    /// `{key: body}` for `{0: body}`.
    fn expression(
        &mut self,
        key: &'static str,
        ty: &'static Ty,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<(), NamedError> {
        let here = &at.key(key)?;
        Entries::open(reader, at)?.expect(0, reader, at)?;
        self.out.open_object(at)?;
        self.out.key(key, here)?;
        self.value(ty, reader, here, scope)?;
        self.out.close_object(at)
    }

    /// A part of the event of a subscription.
    fn event(&mut self, reader: &mut Reader<'_>, at: &Place<'_>) -> Result<(), NamedError> {
        Entries::open(reader, at)?.expect(0, reader, at)?;
        let number = usize::try_from(reader.number(at)?).ok();
        let member = number.and_then(|number| EVENT_MEMBERS.get(number));
        let member = member.ok_or_else(|| self.contradiction("an event", at))?;
        self.out.open_object(at)?;
        self.out.key("$event", at)?;
        self.out.text(member, at)?;
        self.out.close_object(at)
    }

    /// A new record, which travels as BIN.
    pub(super) fn row(
        &mut self,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<(), NamedError> {
        let row = &mut Reader::new(reader.bin(at)?);
        let scope = &Scope {
            inserted: true,
            ..*scope
        };
        self.data(row, at, scope)?;
        row.finish(at)
    }

    /// The data of a record, with the expressions a written one can hold.
    pub(super) fn data(
        &mut self,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<(), NamedError> {
        match reader.token(at)? {
            Token::Array(count) => {
                self.out.open_array(at)?;
                for index in 0..count {
                    self.data(reader, &at.index(index)?, scope)?;
                }
                self.out.close_array(at)
            }
            Token::Map(count) => self.user_map(count, reader, at, scope),
            Token::Ext(OPERAND_TAG, frame) => {
                let operand = &mut Reader::new(frame);
                self.filter_value(operand, at, scope)?;
                operand.finish(at)
            }
            Token::Ext(..) => Err(at.refuse("a field name as a value has no named form")),
            scalar => self.out.scalar(&scalar, at),
        }
    }

    /// `{name: value}` of the next `count` fields.
    fn user_map(
        &mut self,
        count: usize,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<(), NamedError> {
        let map = &mut self.out.open_user_map(at)?;
        for _ in 0..count {
            let name = self.name(reader.field_key(at)?, scope.repo, at)?;
            let here = &at.key(&name)?;
            // The server says so as well, but after it has registered the name.
            if scope.inserted && EXPRESSIONS.contains(&&*name) {
                return Err(here.refuse(format!(
                    "no new record can have a field named {:?}: write the expression with the \
                     functions of `val`, or store the field with an update or an upsert",
                    clip(&name)
                )));
            }
            self.out.user_key(map, &name, here)?;
            self.data(reader, here, scope)?;
        }
        self.out.close_user_map(map, at)
    }

    /// A member whose type is a 32-bit float: a whole number as it is, another one
    /// as the shortest that is read as this one. The type is known in its place, so
    /// a whole number needs no tag.
    pub(super) fn float32(&mut self, value: f32, at: &Place<'_>) -> Result<(), NamedError> {
        let exact = f64::from(value);
        if value.fract() != 0.0 {
            let shortest = value.to_string().parse().ok();
            let shortest = shortest.filter(|near: &f64| *near as f32 == value);
            return self.out.float(shortest.unwrap_or(exact), at);
        }
        let is_negative_zero = exact == 0.0 && exact.is_sign_negative();
        if exact.abs() <= MAX_SAFE_INTEGER as f64 && !is_negative_zero {
            return self.out.signed(exact as i64, at);
        }
        self.out.float(exact, at)
    }
}
