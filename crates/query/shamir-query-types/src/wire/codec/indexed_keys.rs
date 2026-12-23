//! Serializer adapter that substitutes declaration-order ids for struct keys and enum tags.

use rmpv::Value;
use serde::ser::{
    self, Serialize, SerializeMap, SerializeSeq, SerializeStruct, SerializeStructVariant,
    SerializeTuple, SerializeTupleStruct, SerializeTupleVariant, Serializer,
};
use std::io::Cursor;

/// Wraps a serializer and emits numeric struct keys and enum variant indexes.
/// `rename` does not affect declaration order. `flatten` is forwarded unchanged
/// as a dynamic map, so it is unsupported as the indexed outer-field wire form.
pub struct IndexedKeys<S>(pub S);
struct IndexedValue<'a, T: ?Sized>(&'a T);

/// Serializes `value` through the indexed-keys adapter, so hand-written wire
/// types never construct the adapter outside the codec.
pub(crate) fn serialize_indexed<T: Serialize + ?Sized, S: Serializer>(
    value: &T,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    value.serialize(IndexedKeys(serializer))
}

impl<T: Serialize + ?Sized> Serialize for IndexedValue<'_, T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(IndexedKeys(serializer))
    }
}

/// Wraps sequence and tuple serializers, recursively indexing nested values.
/// `S` is the underlying serializer's sequence/tuple state.
pub struct IndexedSeq<S>(S);
impl<S: SerializeSeq> SerializeSeq for IndexedSeq<S> {
    type Ok = S::Ok;
    type Error = S::Error;
    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), S::Error> {
        self.0.serialize_element(&IndexedValue(value))
    }
    fn end(self) -> Result<S::Ok, S::Error> {
        self.0.end()
    }
}
impl<S: SerializeTuple> SerializeTuple for IndexedSeq<S> {
    type Ok = S::Ok;
    type Error = S::Error;
    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), S::Error> {
        self.0.serialize_element(&IndexedValue(value))
    }
    fn end(self) -> Result<S::Ok, S::Error> {
        self.0.end()
    }
}
/// Wraps tuple-struct serialization and recursively adapts nested values.
/// `S` is the underlying tuple-struct serializer state.
pub struct IndexedTupleStruct<S>(S);
impl<S: SerializeTupleStruct> SerializeTupleStruct for IndexedTupleStruct<S> {
    type Ok = S::Ok;
    type Error = S::Error;
    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), S::Error> {
        self.0.serialize_field(&IndexedValue(value))
    }
    fn end(self) -> Result<S::Ok, S::Error> {
        self.0.end()
    }
}
/// Wraps dynamic maps without changing their keys and adapts nested values.
/// `M` is the underlying map serializer state.
pub struct IndexedMap<M>(M);
impl<M: SerializeMap> SerializeMap for IndexedMap<M> {
    type Ok = M::Ok;
    type Error = M::Error;
    fn serialize_key<T: Serialize + ?Sized>(&mut self, key: &T) -> Result<(), M::Error> {
        self.0.serialize_key(key)
    }
    fn serialize_value<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), M::Error> {
        self.0.serialize_value(&IndexedValue(value))
    }
    fn serialize_entry<K: Serialize + ?Sized, V: Serialize + ?Sized>(
        &mut self,
        key: &K,
        value: &V,
    ) -> Result<(), M::Error> {
        self.0.serialize_entry(key, &IndexedValue(value))
    }
    fn end(self) -> Result<M::Ok, M::Error> {
        self.0.end()
    }
}
/// Declared field-name -> wire slot table for `BatchRequest`. Its `name`
/// member carries unconditional `#[serde(skip_serializing)]`, so Serde never
/// calls `skip_field` for it and sequential numbering would shift every later
/// field; the table pins each field to its declaration slot instead.
///
/// Retired members are deliberately ABSENT so any accidental serialization of
/// them fails with "unknown field" instead of emitting a tombstone slot:
/// member 1 (`name`) is forbidden on the wire (FK1 §7), and members 11
/// (`interner_epochs`) / 12 (`result_encoding`) are tombstoned ambient-name
/// channels (FK1 §B). Member 13 (`scopes`) is serialized by `BatchRequest`'s
/// hand-written `Serialize` through a dynamic map, never through this struct
/// path.
const BATCH_REQUEST_SLOTS: &[(&str, u64)] = &[
    ("id", 0),
    ("transactional", 2),
    ("isolation", 3),
    ("durability", 4),
    ("index_visibility", 5),
    ("visibility_wait", 6),
    ("queries", 7),
    ("return_all", 8),
    ("return_only", 9),
    ("limits", 10),
];

/// Streams struct fields as numeric-keyed map entries through the wrapped
/// serializer. The map header uses the serializer-provided `len` contract
/// (the count of fields actually written, since Serde never invokes
/// `serialize_field` for skipped fields), and each entry is written as it
/// arrives. Declaration slots come from `BATCH_REQUEST_SLOTS` for
/// `BatchRequest` (whose skipped `name` field never reaches `skip_field`);
/// other structs fall back to sequential numbering advanced by `skip_field`.
pub struct IndexedStruct<M> {
    map: M,
    slots: Option<&'static [(&'static str, u64)]>,
    next: u64,
}
impl<M: SerializeMap> SerializeStruct for IndexedStruct<M> {
    type Ok = M::Ok;
    type Error = M::Error;
    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        name: &'static str,
        value: &T,
    ) -> Result<(), M::Error> {
        let index = match self.slots.and_then(|slots| {
            slots
                .iter()
                .find(|(field, _)| *field == name)
                .map(|(_, slot)| *slot)
        }) {
            Some(slot) => slot,
            None if self.slots.is_none() => {
                let index = self.next;
                self.next += 1;
                index
            }
            None => {
                return Err(ser::Error::custom(format_args!(
                    "unknown field `{}` for `BatchRequest` indexed slot table",
                    name
                )));
            }
        };
        self.map.serialize_entry(&index, &IndexedValue(value))
    }
    fn skip_field(&mut self, _: &'static str) -> Result<(), M::Error> {
        self.next += 1;
        Ok(())
    }
    fn end(self) -> Result<M::Ok, M::Error> {
        self.map.end()
    }
}
/// Encodes tuple variants as a one-entry numeric map containing an array payload.
/// Only the fields of this variant are buffered; each captured value is replayed
/// through the wrapped serializer at `end`.
pub struct TupleVariant<S> {
    serializer: S,
    index: u32,
    values: Vec<Value>,
}
fn capture_value<T: Serialize + ?Sized>(value: &T) -> Result<Value, String> {
    let encoded = rmp_serde::to_vec(&IndexedValue(value)).map_err(|error| error.to_string())?;
    rmpv::decode::read_value(&mut Cursor::new(encoded)).map_err(|error| error.to_string())
}
struct TuplePayload<'a>(&'a [Value]);
impl Serialize for TuplePayload<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut sequence = serializer.serialize_seq(Some(self.0.len()))?;
        for value in self.0 {
            sequence.serialize_element(value)?;
        }
        sequence.end()
    }
}
struct StructVariantPayload<'a>(&'a [(u64, Value)]);
impl Serialize for StructVariantPayload<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (key, value) in self.0 {
            map.serialize_entry(key, value)?;
        }
        map.end()
    }
}
impl<S: Serializer> SerializeTupleVariant for TupleVariant<S> {
    type Ok = S::Ok;
    type Error = S::Error;
    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), S::Error> {
        self.values
            .push(capture_value(value).map_err(ser::Error::custom)?);
        Ok(())
    }
    fn end(self) -> Result<S::Ok, S::Error> {
        let mut map = self.serializer.serialize_map(Some(1))?;
        map.serialize_entry(&self.index, &TuplePayload(&self.values))?;
        map.end()
    }
}
/// Encodes struct variants as a one-entry numeric map containing indexed fields.
/// Only the fields of this variant are buffered, then replayed through the wrapped serializer.
pub struct IndexedStructVariant<S> {
    serializer: S,
    index: u32,
    fields: Vec<(u64, Value)>,
    next: u64,
}
impl<S: Serializer> SerializeStructVariant for IndexedStructVariant<S> {
    type Ok = S::Ok;
    type Error = S::Error;
    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        _: &'static str,
        value: &T,
    ) -> Result<(), S::Error> {
        let key = self.next;
        self.next += 1;
        self.fields
            .push((key, capture_value(value).map_err(ser::Error::custom)?));
        Ok(())
    }
    fn skip_field(&mut self, _: &'static str) -> Result<(), S::Error> {
        self.next += 1;
        Ok(())
    }
    fn end(self) -> Result<S::Ok, S::Error> {
        let mut map = self.serializer.serialize_map(Some(1))?;
        map.serialize_entry(&self.index, &StructVariantPayload(&self.fields))?;
        map.end()
    }
}

impl<S: Serializer> Serializer for IndexedKeys<S> {
    type Ok = S::Ok;
    type Error = S::Error;
    type SerializeSeq = IndexedSeq<S::SerializeSeq>;
    type SerializeTuple = IndexedSeq<S::SerializeTuple>;
    type SerializeTupleStruct = IndexedTupleStruct<S::SerializeTupleStruct>;
    type SerializeTupleVariant = TupleVariant<S>;
    type SerializeMap = IndexedMap<S::SerializeMap>;
    type SerializeStruct = IndexedStruct<S::SerializeMap>;
    type SerializeStructVariant = IndexedStructVariant<S>;
    fn serialize_bool(self, v: bool) -> Result<S::Ok, S::Error> {
        self.0.serialize_bool(v)
    }
    fn serialize_i8(self, v: i8) -> Result<S::Ok, S::Error> {
        self.0.serialize_i8(v)
    }
    fn serialize_i16(self, v: i16) -> Result<S::Ok, S::Error> {
        self.0.serialize_i16(v)
    }
    fn serialize_i32(self, v: i32) -> Result<S::Ok, S::Error> {
        self.0.serialize_i32(v)
    }
    fn serialize_i64(self, v: i64) -> Result<S::Ok, S::Error> {
        self.0.serialize_i64(v)
    }
    fn serialize_i128(self, v: i128) -> Result<S::Ok, S::Error> {
        self.0.serialize_i128(v)
    }
    fn serialize_u8(self, v: u8) -> Result<S::Ok, S::Error> {
        self.0.serialize_u8(v)
    }
    fn serialize_u16(self, v: u16) -> Result<S::Ok, S::Error> {
        self.0.serialize_u16(v)
    }
    fn serialize_u32(self, v: u32) -> Result<S::Ok, S::Error> {
        self.0.serialize_u32(v)
    }
    fn serialize_u64(self, v: u64) -> Result<S::Ok, S::Error> {
        self.0.serialize_u64(v)
    }
    fn serialize_u128(self, v: u128) -> Result<S::Ok, S::Error> {
        self.0.serialize_u128(v)
    }
    fn serialize_f32(self, v: f32) -> Result<S::Ok, S::Error> {
        self.0.serialize_f32(v)
    }
    fn serialize_f64(self, v: f64) -> Result<S::Ok, S::Error> {
        self.0.serialize_f64(v)
    }
    fn serialize_char(self, v: char) -> Result<S::Ok, S::Error> {
        self.0.serialize_char(v)
    }
    fn serialize_str(self, v: &str) -> Result<S::Ok, S::Error> {
        self.0.serialize_str(v)
    }
    fn serialize_bytes(self, v: &[u8]) -> Result<S::Ok, S::Error> {
        self.0.serialize_bytes(v)
    }
    fn serialize_none(self) -> Result<S::Ok, S::Error> {
        self.0.serialize_none()
    }
    fn serialize_some<T: Serialize + ?Sized>(self, v: &T) -> Result<S::Ok, S::Error> {
        self.0.serialize_some(&IndexedValue(v))
    }
    fn serialize_unit(self) -> Result<S::Ok, S::Error> {
        self.0.serialize_unit()
    }
    fn serialize_unit_struct(self, n: &'static str) -> Result<S::Ok, S::Error> {
        self.0.serialize_unit_struct(n)
    }
    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        n: &'static str,
        v: &T,
    ) -> Result<S::Ok, S::Error> {
        self.0.serialize_newtype_struct(n, &IndexedValue(v))
    }
    fn serialize_seq(self, n: Option<usize>) -> Result<Self::SerializeSeq, S::Error> {
        Ok(IndexedSeq(self.0.serialize_seq(n)?))
    }
    fn serialize_tuple(self, n: usize) -> Result<Self::SerializeTuple, S::Error> {
        Ok(IndexedSeq(self.0.serialize_tuple(n)?))
    }
    fn serialize_tuple_struct(
        self,
        n: &'static str,
        l: usize,
    ) -> Result<Self::SerializeTupleStruct, S::Error> {
        Ok(IndexedTupleStruct(self.0.serialize_tuple_struct(n, l)?))
    }
    fn serialize_map(self, n: Option<usize>) -> Result<Self::SerializeMap, S::Error> {
        Ok(IndexedMap(self.0.serialize_map(n)?))
    }
    fn serialize_struct(
        self,
        name: &'static str,
        len: usize,
    ) -> Result<Self::SerializeStruct, S::Error> {
        let slots = if name == "BatchRequest" {
            Some(BATCH_REQUEST_SLOTS)
        } else {
            None
        };
        Ok(IndexedStruct {
            map: self.0.serialize_map(Some(len))?,
            slots,
            next: 0,
        })
    }
    fn serialize_unit_variant(
        self,
        _: &'static str,
        index: u32,
        _: &'static str,
    ) -> Result<S::Ok, S::Error> {
        self.0.serialize_u32(index)
    }
    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        index: u32,
        _: &'static str,
        value: &T,
    ) -> Result<S::Ok, S::Error> {
        let mut map = self.0.serialize_map(Some(1))?;
        map.serialize_entry(&index, &IndexedValue(value))?;
        map.end()
    }
    fn serialize_tuple_variant(
        self,
        _: &'static str,
        index: u32,
        _: &'static str,
        len: usize,
    ) -> Result<Self::SerializeTupleVariant, S::Error> {
        Ok(TupleVariant {
            serializer: self.0,
            index,
            values: Vec::with_capacity(len),
        })
    }
    fn serialize_struct_variant(
        self,
        _: &'static str,
        index: u32,
        _: &'static str,
        len: usize,
    ) -> Result<Self::SerializeStructVariant, S::Error> {
        Ok(IndexedStructVariant {
            serializer: self.0,
            index,
            fields: Vec::with_capacity(len),
            next: 0,
        })
    }
    fn is_human_readable(&self) -> bool {
        self.0.is_human_readable()
    }
}
