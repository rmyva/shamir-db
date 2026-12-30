//! The dispatcher: every type of the tables, and the types with a rule of
//! their own.

use crate::json::Place;
use crate::reply::bytes::{Reader, Token};
use crate::reply::walk::dictionary::Scope;
use crate::reply::walk::root::Walk;
use crate::tables::{Ty, TypeDef};
use crate::NamedError;

impl<'w> Walk<'w> {
    /// The value of a place of type `ty`.
    pub(in crate::reply::walk) fn value(
        &mut self,
        ty: &'static Ty,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'w>,
    ) -> Result<(), NamedError> {
        match ty {
            Ty::Bool => self.out.boolean(reader.boolean(at)?, at),
            Ty::Unsigned(max) => match reader.unsigned(at)? {
                value if value <= *max => self.out.unsigned(value, at),
                value => Err(at.refuse(format!("the reply has {value} where {max} is the most"))),
            },
            Ty::NonZeroText => {
                let text = reader.text(at)?;
                let value = text.parse().ok().filter(|value| *value != 0);
                let value = value.ok_or_else(|| {
                    at.refuse("the reply has a text that is no positive integer of 64 bits")
                })?;
                self.out.unsigned(value, at)
            }
            Ty::Signed => self.out.signed(reader.signed(at)?, at),
            Ty::F32 | Ty::F64 => self.out.float(reader.float(at)?, at),
            Ty::Str => self.out.text(reader.text(at)?, at),
            Ty::Bytes => self.byte_text(None, reader, at),
            Ty::FixedBytes(len) | Ty::ByteArray(len) => self.byte_text(Some(*len), reader, at),
            Ty::Option(_) if reader.at_nil() => {
                reader.nil(at)?;
                self.out.null(at)
            }
            Ty::Option(inner) => self.value(inner, reader, at, scope),
            Ty::List(item) => self.list(item, None, reader, at, scope),
            Ty::Fixed(len, item) => self.list(item, Some(*len), reader, at, scope),
            Ty::Named(name) => self.named(name, reader, at, scope),
        }
    }

    /// Bytes: the codec writes them as BIN or as an array of numbers.
    fn byte_text(
        &mut self,
        len: Option<usize>,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
    ) -> Result<(), NamedError> {
        let mut read = Vec::new();
        let bytes = match reader.token(at)? {
            Token::Bin(bytes) => bytes,
            Token::Array(count) => {
                for _ in 0..count {
                    let byte = u8::try_from(reader.number(at)?).ok();
                    read.push(byte.ok_or_else(|| at.refuse("the reply has a byte above 255"))?);
                }
                read.as_slice()
            }
            other => {
                return Err(at.refuse(format!("the reply has {} where bytes belong", other.kind())));
            }
        };
        match len {
            Some(len) if len != bytes.len() => {
                Err(at.refuse(format!("the reply has {} bytes, not {len}", bytes.len())))
            }
            _ => self.out.bytes(bytes, at),
        }
    }

    fn list(
        &mut self,
        item: &'static Ty,
        len: Option<usize>,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'w>,
    ) -> Result<(), NamedError> {
        let count = reader.array_len(at)?;
        if len.is_some_and(|len| len != count) {
            return Err(at.refuse("the reply has another number of elements than the type"));
        }
        self.out.open_array(at)?;
        for index in 0..count {
            self.value(item, reader, &at.index(index)?, scope)?;
        }
        self.out.close_array(at)
    }

    pub(in crate::reply::walk) fn named(
        &mut self,
        name: &'static str,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'w>,
    ) -> Result<(), NamedError> {
        match name {
            // Canonical base58 text.
            "RecordId" => self.out.text(reader.text(at)?, at),
            "WireFault" => self.fault(reader, at),
            "ReplyFault" => self.fault_of_reply(reader, at),
            "FaultLabel" => self.fault_label(reader, at),
            "TransactionInfo" => self.transaction(reader, at, scope),
            "SubscribeGrant" => self.grant(reader, at, scope),
            "CallerId" => self.caller_id(reader, at),
            "Results" => self.top_results(reader, at),
            "OpAlias" => self.op_alias(reader, at),
            "Edges" => self.edges(reader, at, scope),
            "QueryRecord" => self.query_record(reader, at, scope),
            "RecordKey" => self.record_key(reader, at),
            "PackedRecord" => self.packed_record(reader, at, scope),
            "ResultValue" => self.result_value(reader, at, scope),
            "Retired" => Err(at.refuse("this member is retired and no reply has it")),
            "OpTable" => self.op_table(reader, at, scope),
            "DictionaryEntry" => self.dictionary_entry(reader, at),
            "Mappings" => self.mappings(reader, at, scope),
            "Leaf" => self.leaf(reader, at),
            "DVal" => self.data(reader, at, scope),
            "FilterValue" => self.filter_value(reader, at, scope),
            "FieldPath" => self.field_target(reader, at, scope),
            "FieldName" => self.field_name(reader, at, scope),
            "IdPath" => self.id_path(reader, at, scope),
            _ => match self.tables.types.get(name) {
                Some(TypeDef::Struct(_)) => self.record(name, reader, at, scope),
                Some(TypeDef::Enum(def)) => self.enum_value(name, def, reader, at, scope),
                Some(TypeDef::Newtype(inner)) => self.value(inner, reader, at, scope),
                None => Err(self.contradiction(name)),
            },
        }
    }
}
