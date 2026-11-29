//! Narrow WIRE-DICT-2a serializer adapter prototype. Production wire paths remain unchanged.
use crate::admin::{CreateIndexOp, CreateTableOp};
use crate::batch::{BatchLimits, BatchOp, BatchRequest, BatchResponse, QueryEntry, ResultEncoding};
use crate::filter::{Filter, FilterValue};
use crate::read::ReadQuery;
use crate::wire::db_message::{DbRequest, DbResponse};
use serde::ser::{
    self, SerializeMap, SerializeSeq, SerializeStruct, SerializeStructVariant, SerializeTuple,
    SerializeTupleStruct, SerializeTupleVariant,
};
use serde::{Serialize, Serializer};
use shamir_collections::TMap;
use shamir_types::types::value::QueryValue;
use std::fmt;

#[derive(Debug)]
struct CaptureError(String);

impl fmt::Display for CaptureError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for CaptureError {}

impl ser::Error for CaptureError {
    fn custom<T: fmt::Display>(message: T) -> Self {
        Self(message.to_string())
    }
}
#[derive(Clone)]
enum Captured {
    Bool(bool),
    I8(i8),
    I16(i16),
    I32(i32),
    I64(i64),
    I128(i128),
    U8(u8),
    U16(u16),
    U32(u32),
    U64(u64),
    U128(u128),
    F32(f32),
    F64(f64),
    Char(char),
    Str(String),
    Bytes(Vec<u8>),
    None,
    Some(Box<Captured>),
    Unit,
    UnitStruct(&'static str),
    NewtypeStruct(&'static str, Box<Captured>),
    Seq(Vec<Captured>),
    Map(Vec<(Captured, Captured)>),
}

impl Serialize for Captured {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Bool(value) => serializer.serialize_bool(*value),
            Self::I8(value) => serializer.serialize_i8(*value),
            Self::I16(value) => serializer.serialize_i16(*value),
            Self::I32(value) => serializer.serialize_i32(*value),
            Self::I64(value) => serializer.serialize_i64(*value),
            Self::I128(value) => serializer.serialize_i128(*value),
            Self::U8(value) => serializer.serialize_u8(*value),
            Self::U16(value) => serializer.serialize_u16(*value),
            Self::U32(value) => serializer.serialize_u32(*value),
            Self::U64(value) => serializer.serialize_u64(*value),
            Self::U128(value) => serializer.serialize_u128(*value),
            Self::F32(value) => serializer.serialize_f32(*value),
            Self::F64(value) => serializer.serialize_f64(*value),
            Self::Char(value) => serializer.serialize_char(*value),
            Self::Str(value) => serializer.serialize_str(value),
            Self::Bytes(value) => serializer.serialize_bytes(value),
            Self::None => serializer.serialize_none(),
            Self::Some(value) => serializer.serialize_some(value),
            Self::Unit => serializer.serialize_unit(),
            Self::UnitStruct(name) => serializer.serialize_unit_struct(name),
            Self::NewtypeStruct(name, value) => {
                serializer.serialize_newtype_struct(name, value.as_ref())
            }
            Self::Seq(values) => {
                let mut sequence = serializer.serialize_seq(Some(values.len()))?;
                for value in values {
                    sequence.serialize_element(value)?;
                }
                sequence.end()
            }
            Self::Map(entries) => {
                let mut map = serializer.serialize_map(Some(entries.len()))?;
                for (key, value) in entries {
                    map.serialize_entry(key, value)?;
                }
                map.end()
            }
        }
    }
}

fn capture<T: Serialize + ?Sized>(value: &T) -> Result<Captured, CaptureError> {
    value.serialize(Capture)
}

struct IndexedKeys<S>(S);
struct IndexedValue<'a, T: ?Sized>(&'a T);

impl<T: Serialize + ?Sized> Serialize for IndexedValue<'_, T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(IndexedKeys(serializer))
    }
}

struct Capture;
struct CaptureSequence(Vec<Captured>);

impl SerializeSeq for CaptureSequence {
    type Ok = Captured;
    type Error = CaptureError;

    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Self::Error> {
        self.0.push(capture(value)?);
        Ok(())
    }

    fn end(self) -> Result<Self::Ok, Self::Error> {
        Ok(Captured::Seq(self.0))
    }
}

impl SerializeTuple for CaptureSequence {
    type Ok = Captured;
    type Error = CaptureError;

    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Self::Error> {
        self.0.push(capture(value)?);
        Ok(())
    }

    fn end(self) -> Result<Self::Ok, Self::Error> {
        Ok(Captured::Seq(self.0))
    }
}

impl SerializeTupleStruct for CaptureSequence {
    type Ok = Captured;
    type Error = CaptureError;

    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Self::Error> {
        self.0.push(capture(value)?);
        Ok(())
    }

    fn end(self) -> Result<Self::Ok, Self::Error> {
        Ok(Captured::Seq(self.0))
    }
}

struct CaptureMap {
    entries: Vec<(Captured, Captured)>,
    pending_key: Option<Captured>,
}

impl SerializeMap for CaptureMap {
    type Ok = Captured;
    type Error = CaptureError;

    fn serialize_key<T: Serialize + ?Sized>(&mut self, key: &T) -> Result<(), Self::Error> {
        self.pending_key = Some(capture(key)?);
        Ok(())
    }

    fn serialize_value<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Self::Error> {
        let key = self
            .pending_key
            .take()
            .ok_or_else(|| CaptureError("map value without key".into()))?;
        self.entries.push((key, capture(value)?));
        Ok(())
    }

    fn serialize_entry<K: Serialize + ?Sized, V: Serialize + ?Sized>(
        &mut self,
        key: &K,
        value: &V,
    ) -> Result<(), Self::Error> {
        self.entries.push((capture(key)?, capture(value)?));
        Ok(())
    }

    fn end(self) -> Result<Self::Ok, Self::Error> {
        Ok(Captured::Map(self.entries))
    }
}

struct CaptureStruct {
    entries: Vec<(Captured, Captured)>,
    next_index: u64,
}

impl SerializeStruct for CaptureStruct {
    type Ok = Captured;
    type Error = CaptureError;

    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        _key: &'static str,
        value: &T,
    ) -> Result<(), Self::Error> {
        let index = self.next_index;
        self.next_index += 1;
        self.entries.push((Captured::U64(index), capture(value)?));
        Ok(())
    }

    fn skip_field(&mut self, _key: &'static str) -> Result<(), Self::Error> {
        self.next_index += 1;
        Ok(())
    }

    fn end(self) -> Result<Self::Ok, Self::Error> {
        Ok(Captured::Map(self.entries))
    }
}

struct CaptureTupleVariant {
    index: u32,
    values: Vec<Captured>,
}

impl SerializeTupleVariant for CaptureTupleVariant {
    type Ok = Captured;
    type Error = CaptureError;

    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Self::Error> {
        self.values.push(capture(value)?);
        Ok(())
    }

    fn end(self) -> Result<Self::Ok, Self::Error> {
        Ok(Captured::Map(vec![(
            Captured::U64(u64::from(self.index)),
            Captured::Seq(self.values),
        )]))
    }
}

struct CaptureStructVariant {
    index: u32,
    entries: Vec<(Captured, Captured)>,
    next_index: u64,
}

impl SerializeStructVariant for CaptureStructVariant {
    type Ok = Captured;
    type Error = CaptureError;

    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        _key: &'static str,
        value: &T,
    ) -> Result<(), Self::Error> {
        let index = self.next_index;
        self.next_index += 1;
        self.entries.push((Captured::U64(index), capture(value)?));
        Ok(())
    }

    fn skip_field(&mut self, _key: &'static str) -> Result<(), Self::Error> {
        self.next_index += 1;
        Ok(())
    }

    fn end(self) -> Result<Self::Ok, Self::Error> {
        Ok(Captured::Map(vec![(
            Captured::U64(u64::from(self.index)),
            Captured::Map(self.entries),
        )]))
    }
}

impl Serializer for Capture {
    type Ok = Captured;
    type Error = CaptureError;
    type SerializeSeq = CaptureSequence;
    type SerializeTuple = CaptureSequence;
    type SerializeTupleStruct = CaptureSequence;
    type SerializeTupleVariant = CaptureTupleVariant;
    type SerializeMap = CaptureMap;
    type SerializeStruct = CaptureStruct;
    type SerializeStructVariant = CaptureStructVariant;

    fn serialize_bool(self, value: bool) -> Result<Self::Ok, Self::Error> {
        Ok(Captured::Bool(value))
    }
    fn serialize_i8(self, value: i8) -> Result<Self::Ok, Self::Error> {
        Ok(Captured::I8(value))
    }
    fn serialize_i16(self, value: i16) -> Result<Self::Ok, Self::Error> {
        Ok(Captured::I16(value))
    }
    fn serialize_i32(self, value: i32) -> Result<Self::Ok, Self::Error> {
        Ok(Captured::I32(value))
    }
    fn serialize_i64(self, value: i64) -> Result<Self::Ok, Self::Error> {
        Ok(Captured::I64(value))
    }
    fn serialize_i128(self, value: i128) -> Result<Self::Ok, Self::Error> {
        Ok(Captured::I128(value))
    }
    fn serialize_u8(self, value: u8) -> Result<Self::Ok, Self::Error> {
        Ok(Captured::U8(value))
    }
    fn serialize_u16(self, value: u16) -> Result<Self::Ok, Self::Error> {
        Ok(Captured::U16(value))
    }
    fn serialize_u32(self, value: u32) -> Result<Self::Ok, Self::Error> {
        Ok(Captured::U32(value))
    }
    fn serialize_u64(self, value: u64) -> Result<Self::Ok, Self::Error> {
        Ok(Captured::U64(value))
    }
    fn serialize_u128(self, value: u128) -> Result<Self::Ok, Self::Error> {
        Ok(Captured::U128(value))
    }
    fn serialize_f32(self, value: f32) -> Result<Self::Ok, Self::Error> {
        Ok(Captured::F32(value))
    }
    fn serialize_f64(self, value: f64) -> Result<Self::Ok, Self::Error> {
        Ok(Captured::F64(value))
    }
    fn serialize_char(self, value: char) -> Result<Self::Ok, Self::Error> {
        Ok(Captured::Char(value))
    }
    fn serialize_str(self, value: &str) -> Result<Self::Ok, Self::Error> {
        Ok(Captured::Str(value.to_owned()))
    }
    fn serialize_bytes(self, value: &[u8]) -> Result<Self::Ok, Self::Error> {
        Ok(Captured::Bytes(value.to_vec()))
    }
    fn serialize_none(self) -> Result<Self::Ok, Self::Error> {
        Ok(Captured::None)
    }
    fn serialize_some<T: Serialize + ?Sized>(self, value: &T) -> Result<Self::Ok, Self::Error> {
        Ok(Captured::Some(Box::new(capture(value)?)))
    }
    fn serialize_unit(self) -> Result<Self::Ok, Self::Error> {
        Ok(Captured::Unit)
    }
    fn serialize_unit_struct(self, name: &'static str) -> Result<Self::Ok, Self::Error> {
        Ok(Captured::UnitStruct(name))
    }
    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        name: &'static str,
        value: &T,
    ) -> Result<Self::Ok, Self::Error> {
        Ok(Captured::NewtypeStruct(name, Box::new(capture(value)?)))
    }
    fn serialize_seq(self, _len: Option<usize>) -> Result<Self::SerializeSeq, Self::Error> {
        Ok(CaptureSequence(Vec::new()))
    }
    fn serialize_tuple(self, _len: usize) -> Result<Self::SerializeTuple, Self::Error> {
        Ok(CaptureSequence(Vec::new()))
    }
    fn serialize_tuple_struct(
        self,
        _name: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeTupleStruct, Self::Error> {
        Ok(CaptureSequence(Vec::new()))
    }
    fn serialize_map(self, _len: Option<usize>) -> Result<Self::SerializeMap, Self::Error> {
        Ok(CaptureMap {
            entries: Vec::new(),
            pending_key: None,
        })
    }
    fn serialize_struct(
        self,
        _name: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeStruct, Self::Error> {
        Ok(CaptureStruct {
            entries: Vec::new(),
            next_index: 0,
        })
    }
    fn serialize_unit_variant(
        self,
        _name: &'static str,
        index: u32,
        _variant: &'static str,
    ) -> Result<Self::Ok, Self::Error> {
        Ok(Captured::U64(u64::from(index)))
    }
    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _name: &'static str,
        index: u32,
        _variant: &'static str,
        value: &T,
    ) -> Result<Self::Ok, Self::Error> {
        Ok(Captured::Map(vec![(
            Captured::U64(u64::from(index)),
            capture(value)?,
        )]))
    }
    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        index: u32,
        _variant: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeTupleVariant, Self::Error> {
        Ok(CaptureTupleVariant {
            index,
            values: Vec::new(),
        })
    }
    fn serialize_struct_variant(
        self,
        _name: &'static str,
        index: u32,
        _variant: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeStructVariant, Self::Error> {
        Ok(CaptureStructVariant {
            index,
            entries: Vec::new(),
            next_index: 0,
        })
    }
}

struct IndexedSequence<S>(S);

impl<S: SerializeSeq> SerializeSeq for IndexedSequence<S> {
    type Ok = S::Ok;
    type Error = S::Error;

    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Self::Error> {
        self.0.serialize_element(&IndexedValue(value))
    }
    fn end(self) -> Result<Self::Ok, Self::Error> {
        self.0.end()
    }
}

impl<S: SerializeTuple> SerializeTuple for IndexedSequence<S> {
    type Ok = S::Ok;
    type Error = S::Error;

    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Self::Error> {
        self.0.serialize_element(&IndexedValue(value))
    }
    fn end(self) -> Result<Self::Ok, Self::Error> {
        self.0.end()
    }
}

struct IndexedTupleStruct<S>(S);

impl<S: SerializeTupleStruct> SerializeTupleStruct for IndexedTupleStruct<S> {
    type Ok = S::Ok;
    type Error = S::Error;

    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Self::Error> {
        self.0.serialize_field(&IndexedValue(value))
    }
    fn end(self) -> Result<Self::Ok, Self::Error> {
        self.0.end()
    }
}

struct IndexedMap<M>(M);

impl<M: SerializeMap> SerializeMap for IndexedMap<M> {
    type Ok = M::Ok;
    type Error = M::Error;

    fn serialize_key<T: Serialize + ?Sized>(&mut self, key: &T) -> Result<(), Self::Error> {
        self.0.serialize_key(key)
    }
    fn serialize_value<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Self::Error> {
        self.0.serialize_value(&IndexedValue(value))
    }
    fn serialize_entry<K: Serialize + ?Sized, V: Serialize + ?Sized>(
        &mut self,
        key: &K,
        value: &V,
    ) -> Result<(), Self::Error> {
        self.0.serialize_entry(key, &IndexedValue(value))
    }
    fn end(self) -> Result<Self::Ok, Self::Error> {
        self.0.end()
    }
}

struct IndexedStruct<M> {
    map: M,
    next_index: u64,
}

impl<M: SerializeMap> SerializeStruct for IndexedStruct<M> {
    type Ok = M::Ok;
    type Error = M::Error;

    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        _key: &'static str,
        value: &T,
    ) -> Result<(), Self::Error> {
        let index = self.next_index;
        self.next_index += 1;
        self.map.serialize_entry(&index, &IndexedValue(value))
    }
    fn skip_field(&mut self, _key: &'static str) -> Result<(), Self::Error> {
        self.next_index += 1;
        Ok(())
    }
    fn end(self) -> Result<Self::Ok, Self::Error> {
        self.map.end()
    }
}

fn emit_variant<S: Serializer>(
    serializer: S,
    index: u32,
    payload: Captured,
) -> Result<S::Ok, S::Error> {
    let mut map = serializer.serialize_map(Some(1))?;
    map.serialize_entry(&index, &IndexedValue(&payload))?;
    map.end()
}

struct IndexedTupleVariant<S> {
    serializer: S,
    index: u32,
    values: Vec<Captured>,
}

impl<S: Serializer> SerializeTupleVariant for IndexedTupleVariant<S> {
    type Ok = S::Ok;
    type Error = S::Error;

    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Self::Error> {
        self.values
            .push(capture(value).map_err(<S::Error as ser::Error>::custom)?);
        Ok(())
    }
    fn end(self) -> Result<Self::Ok, Self::Error> {
        emit_variant(self.serializer, self.index, Captured::Seq(self.values))
    }
}

struct IndexedStructVariant<S> {
    serializer: S,
    variant_index: u32,
    entries: Vec<(Captured, Captured)>,
    next_index: u64,
}

impl<S: Serializer> SerializeStructVariant for IndexedStructVariant<S> {
    type Ok = S::Ok;
    type Error = S::Error;

    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        _key: &'static str,
        value: &T,
    ) -> Result<(), Self::Error> {
        let index = self.next_index;
        self.next_index += 1;
        let value = capture(value).map_err(<S::Error as ser::Error>::custom)?;
        self.entries.push((Captured::U64(index), value));
        Ok(())
    }
    fn skip_field(&mut self, _key: &'static str) -> Result<(), Self::Error> {
        self.next_index += 1;
        Ok(())
    }
    fn end(self) -> Result<Self::Ok, Self::Error> {
        emit_variant(
            self.serializer,
            self.variant_index,
            Captured::Map(self.entries),
        )
    }
}

macro_rules! delegate_serializer_methods {
    ($(fn $method:ident($($arg:ident: $ty:ty),*) $(-> $ret:ty)?;)+) => {
        $(
            fn $method(self, $($arg: $ty),*) -> Result<Self::Ok, Self::Error> {
                self.0.$method($($arg),*)
            }
        )+
    };
}

impl<S: Serializer> Serializer for IndexedKeys<S> {
    type Ok = S::Ok;
    type Error = S::Error;
    type SerializeSeq = IndexedSequence<S::SerializeSeq>;
    type SerializeTuple = IndexedSequence<S::SerializeTuple>;
    type SerializeTupleStruct = IndexedTupleStruct<S::SerializeTupleStruct>;
    type SerializeTupleVariant = IndexedTupleVariant<S>;
    type SerializeMap = IndexedMap<S::SerializeMap>;
    type SerializeStruct = IndexedStruct<S::SerializeMap>;
    type SerializeStructVariant = IndexedStructVariant<S>;
    delegate_serializer_methods! {
        fn serialize_bool(value: bool);
        fn serialize_i8(value: i8);
        fn serialize_i16(value: i16);
        fn serialize_i32(value: i32);
        fn serialize_i64(value: i64);
        fn serialize_i128(value: i128);
        fn serialize_u8(value: u8);
        fn serialize_u16(value: u16);
        fn serialize_u32(value: u32);
        fn serialize_u64(value: u64);
        fn serialize_u128(value: u128);
        fn serialize_f32(value: f32);
        fn serialize_f64(value: f64);
        fn serialize_char(value: char);
        fn serialize_str(value: &str);
        fn serialize_bytes(value: &[u8]);
        fn serialize_none();
        fn serialize_unit();
        fn serialize_unit_struct(name: &'static str);
    }
    fn serialize_some<T: Serialize + ?Sized>(self, value: &T) -> Result<Self::Ok, Self::Error> {
        self.0.serialize_some(&IndexedValue(value))
    }
    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        name: &'static str,
        value: &T,
    ) -> Result<Self::Ok, Self::Error> {
        self.0.serialize_newtype_struct(name, &IndexedValue(value))
    }
    fn serialize_seq(self, len: Option<usize>) -> Result<Self::SerializeSeq, Self::Error> {
        Ok(IndexedSequence(self.0.serialize_seq(len)?))
    }
    fn serialize_tuple(self, len: usize) -> Result<Self::SerializeTuple, Self::Error> {
        Ok(IndexedSequence(self.0.serialize_tuple(len)?))
    }
    fn serialize_tuple_struct(
        self,
        name: &'static str,
        len: usize,
    ) -> Result<Self::SerializeTupleStruct, Self::Error> {
        Ok(IndexedTupleStruct(
            self.0.serialize_tuple_struct(name, len)?,
        ))
    }
    fn serialize_map(self, len: Option<usize>) -> Result<Self::SerializeMap, Self::Error> {
        Ok(IndexedMap(self.0.serialize_map(len)?))
    }
    fn serialize_struct(
        self,
        _name: &'static str,
        len: usize,
    ) -> Result<Self::SerializeStruct, Self::Error> {
        Ok(IndexedStruct {
            map: self.0.serialize_map(Some(len))?,
            next_index: 0,
        })
    }
    fn serialize_unit_variant(
        self,
        _name: &'static str,
        index: u32,
        _variant: &'static str,
    ) -> Result<Self::Ok, Self::Error> {
        self.0.serialize_u32(index)
    }
    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _name: &'static str,
        index: u32,
        _variant: &'static str,
        value: &T,
    ) -> Result<Self::Ok, Self::Error> {
        let mut map = self.0.serialize_map(Some(1))?;
        map.serialize_entry(&index, &IndexedValue(value))?;
        map.end()
    }
    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        index: u32,
        _variant: &'static str,
        len: usize,
    ) -> Result<Self::SerializeTupleVariant, Self::Error> {
        Ok(IndexedTupleVariant {
            serializer: self.0,
            index,
            values: Vec::with_capacity(len),
        })
    }
    fn serialize_struct_variant(
        self,
        _name: &'static str,
        index: u32,
        _variant: &'static str,
        len: usize,
    ) -> Result<Self::SerializeStructVariant, Self::Error> {
        Ok(IndexedStructVariant {
            serializer: self.0,
            variant_index: index,
            entries: Vec::with_capacity(len),
            next_index: 0,
        })
    }
}

pub(super) fn indexed<T: Serialize>(value: &T) -> Vec<u8> {
    let mut serializer = rmp_serde::Serializer::new(Vec::new());
    value.serialize(IndexedKeys(&mut serializer)).unwrap();
    serializer.into_inner()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
#[test]
fn production_db_request_execute_indexed_bytes_reach_strict_decoder() {
    let mut queries = TMap::default();
    queries.insert(
        "read".to_string(),
        QueryEntry {
            op: BatchOp::Read(ReadQuery {
                r#where: Some(Filter::Eq {
                    field: vec!["status".to_string()],
                    value: FilterValue::String("active".to_string()),
                }),
                ..ReadQuery::new("events")
            }),
            return_result: true,
            after: Vec::new(),
            when: None,
            abort_on_skip: false,
        },
    );
    queries.insert(
        "table".to_string(),
        QueryEntry {
            op: BatchOp::CreateTable(CreateTableOp {
                create_table: "events".into(),
                repo: "main".into(),
                if_not_exists: true,
                retention: None,
                schema: None,
            }),
            return_result: true,
            after: Vec::new(),
            when: None,
            abort_on_skip: false,
        },
    );
    queries.insert(
        "index".to_string(),
        QueryEntry {
            op: BatchOp::CreateIndex(CreateIndexOp {
                create_index: "idx_events_status".into(),
                table: "events".into(),
                fields: vec![vec!["status".into()]],
                unique: true,
                sorted: false,
                repo: "main".into(),
                index_type: None,
                fts_tokenizer: None,
                fts_language: None,
                functional_op: None,
                functional_args: None,
                vector_dim: None,
                vector_metric: None,
                vector_quantization: None,
                include: Vec::new(),
                if_not_exists: false,
            }),
            return_result: true,
            after: Vec::new(),
            when: None,
            abort_on_skip: false,
        },
    );
    let request = DbRequest::Execute {
        query_version: 4,
        db: "app".into(),
        batch: BatchRequest {
            id: QueryValue::Null,
            name: None,
            transactional: false,
            isolation: None,
            durability: None,
            index_visibility: None,
            visibility_wait: None,
            queries,
            return_all: true,
            return_only: None,
            limits: BatchLimits::default(),
            interner_epochs: TMap::default(),
            result_encoding: ResultEncoding::Name,
        },
    };
    let bytes = indexed(&request);
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../test-vectors/wire-dict-spike.json"
    ))
    .unwrap();
    assert_eq!(
        hex(&bytes),
        fixture["production_dto_probes"]["db_request_execute_nested_filter_create_table_index"]
            ["encoded_hex"]
            .as_str()
            .unwrap()
    );
    let decoded = super::wire_dict_strict_decode::decode::<DbRequest>(&bytes);
    assert!(
        matches!(&decoded, Err(rmp_serde::decode::Error::Syntax(message)) if message == "missing field `op`"),
        "strict decode result; bytes={}, decode={decoded:?}",
        hex(&bytes)
    );
    let plain = rmp_serde::from_slice::<DbRequest>(&bytes);
    assert!(
        matches!(&plain, Err(rmp_serde::decode::Error::Syntax(message)) if message == "missing field `op`"),
        "plain decode result; bytes={}, decode={plain:?}",
        hex(&bytes)
    );
}
#[test]
fn production_db_response_batch_indexed_bytes_reach_strict_decoder() {
    let response = DbResponse::Batch {
        response: BatchResponse {
            id: QueryValue::Null,
            results: TMap::default(),
            execution_plan: Vec::new(),
            edge_provenance: TMap::default(),
            execution_time_us: 0,
            transaction: None,
            interner_delta: TMap::default(),
        },
    };
    let bytes = indexed(&response);
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../test-vectors/wire-dict-spike.json"
    ))
    .unwrap();
    assert_eq!(
        hex(&bytes),
        fixture["production_dto_probes"]["db_response_batch_minimal"]["encoded_hex"]
            .as_str()
            .unwrap()
    );
    let decoded = super::wire_dict_strict_decode::decode::<DbResponse>(&bytes);
    assert!(
        matches!(&decoded, Err(rmp_serde::decode::Error::Syntax(message)) if message == "missing field `kind`"),
        "strict decode result; bytes={}, decode={decoded:?}",
        hex(&bytes)
    );
    let plain = rmp_serde::from_slice::<DbResponse>(&bytes);
    assert!(
        matches!(&plain, Err(rmp_serde::decode::Error::Syntax(message)) if message == "missing field `kind`"),
        "plain decode result; bytes={}, decode={plain:?}",
        hex(&bytes)
    );
}
#[derive(Serialize)]
struct SkipOracle<'a> {
    first: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    omitted: Option<&'a str>,
    last: &'a str,
}
#[derive(Serialize)]
enum VariantOracle {
    Unit,
    Payload(String),
}
#[derive(Serialize)]
enum SyntheticVariants {
    Unit,
    Tuple(u8, Vec<u8>),
    Struct {
        first: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        skipped: Option<u8>,
        nested: Vec<u8>,
    },
}
#[test]
fn indexed_serializer_adapter_counts_skipped_fields() {
    let bytes = hex(&indexed(&SkipOracle {
        first: "a",
        omitted: None,
        last: "z",
    }));
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../test-vectors/wire-dict-spike.json"
    ))
    .unwrap();
    assert_eq!(
        Some(bytes.as_str()),
        fixture["generated_oracles"]["indexed_fields_skip_gap"].as_str()
    );
}
#[test]
fn indexed_serializer_rewrites_unit_and_newtype_variant_callbacks() {
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../test-vectors/wire-dict-spike.json"
    ))
    .unwrap();
    let unit = hex(&indexed(&VariantOracle::Unit));
    assert_eq!(unit, "00");
    assert_eq!(
        Some(unit.as_str()),
        fixture["generated_oracles"]["unit_variant_map"].as_str()
    );
    let payload = hex(&indexed(&VariantOracle::Payload("x".into())));
    assert_eq!(payload, "8101a178");
    assert_eq!(
        Some(payload.as_str()),
        fixture["generated_oracles"]["newtype_variant_map"].as_str()
    );
}
#[test]
fn indexed_serializer_rewrites_tuple_and_struct_variant_callbacks() {
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../test-vectors/wire-dict-spike.json"
    ))
    .unwrap();
    let unit = hex(&indexed(&SyntheticVariants::Unit));
    assert_eq!(unit, "00");
    assert_eq!(
        Some(unit.as_str()),
        fixture["generated_oracles"]["synthetic_unit_variant"].as_str()
    );
    let tuple = hex(&indexed(&SyntheticVariants::Tuple(5, vec![6, 7])));
    assert_eq!(tuple, "81019205920607");
    assert_eq!(
        Some(tuple.as_str()),
        fixture["generated_oracles"]["synthetic_tuple_variant"].as_str()
    );
    let record = hex(&indexed(&SyntheticVariants::Struct {
        first: "a",
        skipped: None,
        nested: vec![9],
    }));
    assert_eq!(record, "81028200a161029109");
    assert_eq!(
        Some(record.as_str()),
        fixture["generated_oracles"]["synthetic_struct_variant_skip_gap"].as_str()
    );
}

fn strict_struct_header(bytes: &[u8]) -> bool {
    let Some((&marker, rest)) = bytes.split_first() else {
        return false;
    };
    let entries = match marker {
        0x80..=0x8f => u32::from(marker & 15),
        0xde if rest.len() >= 2 => u16::from_be_bytes([rest[0], rest[1]]) as u32,
        0xdf if rest.len() >= 4 => u32::from_be_bytes(rest[..4].try_into().unwrap()),
        _ => return false,
    };
    if entries == 0 {
        return false;
    }
    let keys = &rest[match marker {
        0xde => 2,
        0xdf => 4,
        _ => 0,
    }..];
    matches!(keys.first().copied(), Some(0x00..=0x7f | 0xcc..=0xcf))
}
#[test]
fn unsigned_key_marker_probe_accepts_positive_and_rejects_negative() {
    assert!(strict_struct_header(&[0x81, 0, 1]));
    assert!(!strict_struct_header(&[0x81, 0xa1, b'x', 1]));
    assert!(!strict_struct_header(&[0x92, 1, 2]));
    assert!(!strict_struct_header(&[0x81, 0xff, 1]));
}
