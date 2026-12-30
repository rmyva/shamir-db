//! The generic routine: structs, variants and scalars by the tables, the way
//! back from `lower/engine`.

use super::raising::{Raising, Scope};
use crate::json::Place;
use crate::reply::{member, Entries, Reader, Token};
use crate::request::offline::Confirm;
use crate::request::{encode, MAIN};
use crate::tables::{EnumDef, EnumForm, Fallback, Field, Shape, Ty, TypeDef, Variant};
use crate::NamedError;

const TABLE: Ty = Ty::Named("TableRef");

const REPO: &str = "repo";

/// The member that confirms an operation, and what it holds over mcp-jack.
const HMAC: &str = "hmac";
const CONFIRMED: &str = "confirm";

impl Raising<'_> {
    pub(super) fn enumeration(
        &self,
        name: &str,
        at: &Place<'_>,
    ) -> Result<&'static EnumDef, NamedError> {
        self.tables
            .enumeration(name)
            .ok_or_else(|| self.contradiction(name, at))
    }

    pub(super) fn fields(
        &self,
        name: &str,
        at: &Place<'_>,
    ) -> Result<&'static [Field], NamedError> {
        self.tables
            .fields(name)
            .ok_or_else(|| self.contradiction(name, at))
    }

    /// The member `name` of the struct at the reader, which stays where it is.
    pub(super) fn part<'b>(
        &self,
        owner: &str,
        name: &str,
        reader: Reader<'b>,
        at: &Place<'_>,
    ) -> Result<Option<Reader<'b>>, NamedError> {
        self.part_of(self.fields(owner, at)?, name, reader, at)
    }

    pub(super) fn part_of<'b>(
        &self,
        fields: &[Field],
        name: &str,
        reader: Reader<'b>,
        at: &Place<'_>,
    ) -> Result<Option<Reader<'b>>, NamedError> {
        let field = fields.iter().find(|field| field.name == name);
        let field = field.ok_or_else(|| self.contradiction(name, at))?;
        member(reader, field.id, at)
    }

    /// The variant at the reader; its payload is read next, if it has one.
    pub(super) fn variant(
        &self,
        def: &'static EnumDef,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
    ) -> Result<&'static Variant, NamedError> {
        let number = match reader.token(at)? {
            Token::Uint(number) => number,
            Token::Map(1) => reader.number(at)?,
            _ => return Err(self.contradiction("a variant", at)),
        };
        def.numbered(number)
            .ok_or_else(|| self.contradiction("a variant", at))
    }

    /// The value of a place of type `ty`.
    pub(super) fn value(
        &mut self,
        ty: &'static Ty,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<(), NamedError> {
        match ty {
            Ty::Bool => self.out.boolean(reader.boolean(at)?, at),
            Ty::Unsigned(_) => self.out.unsigned(reader.unsigned(at)?, at),
            Ty::NonZeroText => {
                let value = reader.text(at)?.parse().ok();
                let value = value.ok_or_else(|| self.contradiction("a number as text", at))?;
                self.out.unsigned(value, at)
            }
            Ty::Signed => self.out.signed(reader.signed(at)?, at),
            Ty::F32 => self.float32(reader.float(at)? as f32, at),
            Ty::F64 => self.out.float(reader.float(at)?, at),
            Ty::Str => self.out.text(reader.text(at)?, at),
            Ty::Bytes | Ty::FixedBytes(_) => self.out.bytes(reader.bin(at)?, at),
            Ty::ByteArray(_) => {
                self.out.open_array(at)?;
                for _ in 0..reader.array_len(at)? {
                    self.out.unsigned(reader.number(at)?, at)?;
                }
                self.out.close_array(at)
            }
            Ty::Option(_) if reader.at_nil() => {
                reader.nil(at)?;
                self.out.null(at)
            }
            Ty::Option(inner) => self.value(inner, reader, at, scope),
            Ty::List(item) | Ty::Fixed(_, item) => {
                self.out.open_array(at)?;
                for slot in 0..reader.array_len(at)? {
                    let scope = &Scope { slot, ..*scope };
                    self.value(item, reader, &at.index(slot)?, scope)?;
                }
                self.out.close_array(at)
            }
            Ty::Named(name) => self.named(name, reader, at, scope),
        }
    }

    fn named(
        &mut self,
        name: &'static str,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<(), NamedError> {
        match name {
            "TableRef" => self.table_ref(reader, at),
            "FieldPath" => self.field_target(reader, at, scope),
            "IdPath" => self.id_path(reader, at, scope),
            "FieldName" | "ReturningField" => self.field_name(reader, at, scope),
            "AggregateField" => self.aggregate_field(reader, at, scope),
            "FilterValue" => self.filter_value(reader, at, scope),
            "DVal" | "WriteDVal" => self.data(reader, at, scope),
            "InsertRow" => self.row(reader, at, scope),
            "RequestId" => self.out.unsigned(reader.number(at)?, at),
            "Queries" => self.queries(reader, at, scope),
            "OpAlias" => self.op_alias(reader, at, scope),
            "TMap" => self.bindings(reader, at, scope),
            "BindingSlot" => self.binding(reader, at),
            "RecordId" => self.out.text(reader.text(at)?, at),
            _ => match self.tables.types.get(name) {
                Some(TypeDef::Struct(_)) => {
                    self.out.open_object(at)?;
                    self.struct_members(name, reader, at, scope)?;
                    self.out.close_object(at)
                }
                Some(TypeDef::Enum(def)) => self.enum_value(name, def, reader, at, scope),
                Some(TypeDef::Newtype(inner)) => self.value(inner, reader, at, scope),
                None => Err(self.contradiction(name, at)),
            },
        }
    }

    fn enum_value(
        &mut self,
        name: &str,
        def: &'static EnumDef,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<(), NamedError> {
        match def.form {
            EnumForm::External => {
                let variant = self.variant(def, reader, at)?;
                if variant.shape == Shape::Unit {
                    return self.out.text(variant.name, at);
                }
                let here = &at.key(variant.name)?;
                self.out.open_object(at)?;
                self.out.key(variant.name, here)?;
                self.payload(variant, reader, here, scope)?;
                self.out.close_object(at)
            }
            EnumForm::Untagged => {
                let variant = self.variant(def, reader, at)?;
                self.payload(variant, reader, at, scope)
            }
            EnumForm::Tagged(_) | EnumForm::Adjacent { .. } => {
                self.out.open_object(at)?;
                self.flattened(name, reader, at, scope)?;
                self.out.close_object(at)
            }
            EnumForm::Envelope | EnumForm::Beside(_) => Err(self.contradiction(name, at)),
        }
    }

    /// The payload of a variant as a value of its own.
    fn payload(
        &mut self,
        variant: &'static Variant,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<(), NamedError> {
        match (variant.shape, variant.fields.first()) {
            (Shape::Unit, _) => self.out.null(at),
            (Shape::Newtype, Some(field)) => self.value(&field.ty, reader, at, scope),
            (Shape::Newtype, None) => Err(self.contradiction(variant.name, at)),
            (Shape::Struct, _) => {
                self.out.open_object(at)?;
                self.members(&variant.fields, reader, at, scope)?;
                self.out.close_object(at)
            }
        }
    }

    /// A struct or a variant with its tag, into the object that is open.
    pub(super) fn flattened(
        &mut self,
        name: &str,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<(), NamedError> {
        let def = match self.tables.types.get(name) {
            Some(TypeDef::Struct(_)) => return self.struct_members(name, reader, at, scope),
            Some(TypeDef::Enum(def)) => def,
            _ => return Err(self.contradiction(name, at)),
        };
        let variant = self.variant(def, reader, at)?;
        let (tag, content) = match def.form {
            EnumForm::Tagged(tag) => (tag, None),
            EnumForm::Adjacent { tag, content } => (tag, Some(content)),
            _ => return Err(self.contradiction(name, at)),
        };
        self.out.key(tag, at)?;
        self.out.text(variant.name, at)?;
        match (content, variant.shape, variant.fields.first()) {
            (Some(content), _, Some(field)) => {
                let here = &at.key(content)?;
                let scope = &Scope {
                    confirms: false,
                    ..*scope
                };
                self.out.key(content, here)?;
                self.value(&field.ty, reader, here, scope)
            }
            (None, Shape::Unit, _) => Ok(()),
            (None, Shape::Struct, _) => self.members(&variant.fields, reader, at, scope),
            (None, Shape::Newtype, Some(field)) => match field.ty {
                Ty::Named(inner) => self.flattened(inner, reader, at, scope),
                _ => Err(self.contradiction(name, at)),
            },
            _ => Err(self.contradiction(name, at)),
        }
    }

    /// The members of a struct, into the object that is open. One that names a
    /// repository is the scope of its fields.
    fn struct_members(
        &mut self,
        name: &str,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<(), NamedError> {
        let repo = self.repository_of(name, *reader, at)?;
        let scope = &Scope {
            repo: repo.unwrap_or(scope.repo),
            ..*scope
        };
        match name {
            "BatchRequest" => self.batch_members(reader, at, scope),
            "ReadQuery" => self.read_members(reader, at, scope),
            _ => self.members(self.fields(name, at)?, reader, at, scope),
        }
    }

    pub(super) fn members(
        &mut self,
        fields: &'static [Field],
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<(), NamedError> {
        self.each_member(fields, reader, at, |walk, field, reader| {
            walk.member(field, reader, at, scope)
        })?;
        // It is written also where the builder was given no tag.
        let is_gated = fields.iter().any(|field| field.name == HMAC);
        if is_gated && scope.confirms && self.confirm == Confirm::Yes {
            self.out.key(HMAC, at)?;
            self.out.text(CONFIRMED, at)?;
        }
        Ok(())
    }

    /// `write` gets each member with its value at the reader.
    pub(super) fn each_member(
        &mut self,
        fields: &'static [Field],
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        mut write: impl FnMut(&mut Self, &'static Field, &mut Reader<'_>) -> Result<(), NamedError>,
    ) -> Result<(), NamedError> {
        let mut entries = Entries::open(reader, at)?;
        while let Some(number) = entries.next(reader, at)? {
            let field = fields.iter().find(|field| field.id == number);
            let field = field.ok_or_else(|| self.contradiction("a member", at))?;
            write(self, field, reader)?;
        }
        Ok(())
    }

    /// One member, unless it says nothing.
    pub(super) fn member(
        &mut self,
        field: &'static Field,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<(), NamedError> {
        let here = &at.key(field.name)?;
        match field.ty {
            // The server makes both itself.
            Ty::Named("Scopes" | "OutputSlots") => reader.skip(here),
            Ty::Named("OutputSlot") => self.column_label(field.name, reader, here, scope),
            // No tag leaves: it would tell of a session this request is not of.
            _ if field.name == HMAC => reader.skip(here),
            // Only a repository that is named is declared by every operation.
            _ if field.name != REPO && self.is_default(field, *reader, here)? => reader.skip(here),
            _ => {
                self.out.key(field.name, here)?;
                self.value(&field.ty, reader, here, scope)
            }
        }
    }

    /// Whether the value at the reader is what the member means when it is left
    /// out.
    fn is_default(
        &self,
        field: &'static Field,
        mut reader: Reader<'_>,
        at: &Place<'_>,
    ) -> Result<bool, NamedError> {
        // A cleared option inside of an option is written, see `lower`.
        if matches!(&field.ty, Ty::Option(inner) if matches!(**inner, Ty::Option(_))) {
            return Ok(false);
        }
        let of = match &field.default {
            None => return Ok(false),
            Some(Fallback::Value(value)) => return Ok(reader.raw(at)? == encode(value)?),
            Some(Fallback::Struct(name)) => self.fields(name, at)?,
        };
        let mut entries = Entries::open(&mut reader, at)?;
        while let Some(number) = entries.next(&mut reader, at)? {
            let field = of.iter().find(|field| field.id == number);
            let field = field.ok_or_else(|| self.contradiction("a member", at))?;
            if !self.is_default(field, reader, at)? {
                return Ok(false);
            }
            reader.skip(at)?;
        }
        Ok(true)
    }

    /// The repository a struct names: that of its table, else its member `repo`.
    pub(super) fn repository_of<'b>(
        &self,
        name: &str,
        reader: Reader<'b>,
        at: &Place<'_>,
    ) -> Result<Option<&'b str>, NamedError> {
        let fields = self.tables.fields(name).unwrap_or_default();
        let table = fields.iter().find(|field| field.ty == TABLE);
        let is_repo = |field: &&Field| field.name == REPO && field.ty == Ty::Str;
        let Some(field) = table.or_else(|| fields.iter().find(is_repo)) else {
            return Ok(None);
        };
        let Some(mut value) = member(reader, field.id, at)? else {
            return Ok(Some(MAIN));
        };
        if field.ty == Ty::Str {
            return value.text(at).map(Some);
        }
        Ok(Some(match value.token(at)? {
            Token::Array(2) => value.text(at)?,
            _ => MAIN,
        }))
    }

    /// `"table"`, or `["repo", "table"]`.
    fn table_ref(&mut self, reader: &mut Reader<'_>, at: &Place<'_>) -> Result<(), NamedError> {
        match reader.token(at)? {
            Token::Str(table) => self.out.text(table, at),
            Token::Array(2) => {
                self.out.open_array(at)?;
                self.out.text(reader.text(at)?, at)?;
                self.out.text(reader.text(at)?, at)?;
                self.out.close_array(at)
            }
            _ => Err(self.contradiction("a table", at)),
        }
    }
}
