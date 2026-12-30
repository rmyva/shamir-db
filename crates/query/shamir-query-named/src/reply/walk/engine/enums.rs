//! Variants by the form the enum has in named data: a port of
//! `projectExternalEnum`, `projectTaggedEnum` and of the envelopes of
//! `export-receipt-reply.ts`.

use crate::json::Place;
use crate::reply::bytes::{Entries, Reader, Token};
use crate::reply::walk::dictionary::Scope;
use crate::reply::walk::root::Walk;
use crate::tables::{EnumDef, EnumForm, Shape, Ty, TypeDef, Variant};
use crate::NamedError;

impl<'w> Walk<'w> {
    pub(in crate::reply::walk) fn enumeration(
        &self,
        name: &str,
    ) -> Result<&'static EnumDef, NamedError> {
        self.tables
            .enumeration(name)
            .ok_or_else(|| self.contradiction(name))
    }

    /// Which variant the wire has: `number`, or `{number: payload}` with the
    /// payload at the reader.
    pub(in crate::reply::walk) fn variant(
        &self,
        def: &'static EnumDef,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
    ) -> Result<&'static Variant, NamedError> {
        let (number, payload) = match reader.token(at)? {
            Token::Uint(number) => (number, false),
            Token::Map(1) => (reader.number(at)?, true),
            other => {
                return Err(at.refuse(format!(
                    "the reply has {} where a number or a map with one entry tells the variant",
                    other.kind()
                )));
            }
        };
        let variant = numbered(def, number, at)?;
        match (variant.shape, payload) {
            (Shape::Unit, true) => reader.nil(at)?,
            (Shape::Newtype | Shape::Struct, false) => {
                return Err(at.refuse(format!(
                    "the reply has {:?} without its value",
                    variant.name
                )));
            }
            _ => {}
        }
        Ok(variant)
    }

    pub(super) fn enum_value(
        &mut self,
        name: &str,
        def: &'static EnumDef,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'w>,
    ) -> Result<(), NamedError> {
        if let EnumForm::Beside(tag) = def.form {
            let (variant, entries) = self.beside(def, reader, at)?;
            self.out.open_object(at)?;
            self.out.key(tag, at)?;
            self.out.text(variant.name, at)?;
            self.members(name, &variant.fields, entries, reader, at, scope)?;
            return self.out.close_object(at);
        }
        let variant = self.variant(def, reader, at)?;
        match (def.form, variant.shape) {
            (EnumForm::External, Shape::Unit) => self.out.text(variant.name, at),
            (EnumForm::External, _) => {
                self.out.open_object(at)?;
                self.out.key(variant.name, at)?;
                self.payload(name, variant, reader, &at.key(variant.name)?, scope)?;
                self.out.close_object(at)
            }
            (EnumForm::Tagged(tag), _) => {
                self.out.open_object(at)?;
                self.out.key(tag, at)?;
                self.out.text(variant.name, at)?;
                self.beside_tag(name, variant, reader, at, scope)?;
                self.out.close_object(at)
            }
            (EnumForm::Untagged, _) => self.payload(name, variant, reader, at, scope),
            (EnumForm::Adjacent { .. } | EnumForm::Envelope | EnumForm::Beside(_), _) => {
                Err(self.contradiction(name))
            }
        }
    }

    /// The payload of a variant as a value of its own.
    fn payload(
        &mut self,
        name: &str,
        variant: &'static Variant,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'w>,
    ) -> Result<(), NamedError> {
        match (variant.shape, variant.fields.first()) {
            (Shape::Unit, _) => self.out.null(at),
            (Shape::Newtype, Some(field)) => self.value(&field.ty, reader, at, scope),
            (Shape::Newtype, None) => Err(self.contradiction(name)),
            (Shape::Struct, _) => {
                self.out.open_object(at)?;
                let entries = Entries::open(reader, at)?;
                self.members(name, &variant.fields, entries, reader, at, scope)?;
                self.out.close_object(at)
            }
        }
    }

    /// The payload of a variant among the members of the object that is open.
    pub(in crate::reply::walk) fn beside_tag(
        &mut self,
        name: &str,
        variant: &'static Variant,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'w>,
    ) -> Result<(), NamedError> {
        let inner = match (variant.shape, variant.fields.first()) {
            (Shape::Unit, _) => return Ok(()),
            (Shape::Struct, _) => {
                let entries = Entries::open(reader, at)?;
                return self.members(name, &variant.fields, entries, reader, at, scope);
            }
            (Shape::Newtype, Some(field)) => match field.ty {
                Ty::Named(inner) => inner,
                _ => return Err(self.contradiction(name)),
            },
            (Shape::Newtype, None) => return Err(self.contradiction(name)),
        };
        match self.tables.types.get(inner) {
            Some(TypeDef::Struct(_)) => self.struct_members(inner, reader, at, scope),
            Some(TypeDef::Enum(def)) => match def.form {
                EnumForm::Tagged(tag) => {
                    let variant = self.variant(def, reader, at)?;
                    self.out.key(tag, at)?;
                    self.out.text(variant.name, at)?;
                    self.beside_tag(inner, variant, reader, at, scope)
                }
                _ => Err(self.contradiction(inner)),
            },
            _ => Err(self.contradiction(inner)),
        }
    }

    /// `{0: number, ...members}`: the variant and the entries that are left.
    pub(in crate::reply::walk) fn beside(
        &self,
        def: &'static EnumDef,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
    ) -> Result<(&'static Variant, Entries), NamedError> {
        let mut entries = Entries::open(reader, at)?;
        entries.expect(0, reader, at)?;
        let number = reader.number(at)?;
        Ok((numbered(def, number, at)?, entries))
    }

    /// `{0: number, 1: payload}`: `write` gets the variant with its payload at
    /// the reader. What else stands in the envelope is passed over.
    pub(in crate::reply::walk) fn envelope(
        &mut self,
        name: &str,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        write: impl FnOnce(
            &mut Self,
            &'static str,
            &'static Ty,
            &mut Reader<'_>,
        ) -> Result<(), NamedError>,
    ) -> Result<(), NamedError> {
        let def = self.enumeration(name)?;
        let (variant, mut entries) = self.beside(def, reader, at)?;
        entries.expect(1, reader, at)?;
        let field = variant.fields.first();
        let field = field.ok_or_else(|| self.contradiction(name))?;
        write(self, variant.name, &field.ty, reader)?;
        entries.skip_rest(reader, at)
    }
}

/// The variant of a number.
pub(in crate::reply::walk) fn numbered(
    def: &'static EnumDef,
    number: u64,
    at: &Place<'_>,
) -> Result<&'static Variant, NamedError> {
    def.numbered(number)
        .ok_or_else(|| at.refuse(format!("{number} is no variant of what stands here")))
}
