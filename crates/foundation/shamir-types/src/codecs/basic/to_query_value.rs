//! Direct `T: Serialize` -> [`QueryValue`] conversion, with no byte round trip.
//!
//! The tree is the one `rmp_serde`'s struct-as-map encoding decodes to:
//! structs are maps keyed by field name, unit variants are strings, newtype
//! variants are one-entry maps, `u64` above `i64::MAX` is `Big`, and the
//! serializer is not human readable. Two deliberate differences: unsigned map
//! keys are stringified (numeric reply envelopes), and tuple and struct
//! variants are refused.

use std::fmt;

use num_bigint::BigInt;
use serde::ser::{
    self, Serialize, SerializeMap, SerializeSeq, SerializeStruct, SerializeTuple,
    SerializeTupleStruct, Serializer,
};

use crate::types::common::{new_map_wc, TMap};
use crate::types::value::QueryValue;

/// Convert any `Serialize` value into a [`QueryValue`].
pub fn to_query_value<T: Serialize + ?Sized>(value: &T) -> Result<QueryValue, QueryValueSerError> {
    value.serialize(QueryValueSerializer)
}

// ── error ───────────────────────────────────────────────────────────────────

/// Why a value has no [`QueryValue`] form: an unsupported variant shape, a map
/// key that is not a string or unsigned number, or the value's own error.
#[derive(Debug)]
pub struct QueryValueSerError(String);

impl fmt::Display for QueryValueSerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for QueryValueSerError {}

impl ser::Error for QueryValueSerError {
    fn custom<T: fmt::Display>(msg: T) -> Self {
        QueryValueSerError(msg.to_string())
    }
}

// ── serializer ──────────────────────────────────────────────────────────────

/// Zero-sized [`Serializer`] whose `Ok` type is [`QueryValue`].
///
/// Construct a fresh `QueryValueSerializer` for each (recursive) `serialize`
/// call — it carries no state, so the copy is free. Private: only
/// [`to_query_value`] constructs it; the builder associated types (`QvSeq` /
/// `QvMap` / `Unreachable`) are impl details that stay private alongside it.
struct QueryValueSerializer;

impl Serializer for QueryValueSerializer {
    type Ok = QueryValue;
    type Error = QueryValueSerError;

    type SerializeSeq = QvSeq;
    type SerializeTuple = QvSeq;
    type SerializeTupleStruct = QvSeq;
    type SerializeTupleVariant = Unreachable;
    type SerializeMap = QvMap;
    type SerializeStruct = QvMap;
    type SerializeStructVariant = Unreachable;

    fn is_human_readable(&self) -> bool {
        false
    }

    // ── primitives ──────────────────────────────────────────────────────────

    fn serialize_bool(self, v: bool) -> Result<QueryValue, QueryValueSerError> {
        Ok(QueryValue::Bool(v))
    }

    fn serialize_i8(self, v: i8) -> Result<QueryValue, QueryValueSerError> {
        Ok(QueryValue::Int(v as i64))
    }
    fn serialize_i16(self, v: i16) -> Result<QueryValue, QueryValueSerError> {
        Ok(QueryValue::Int(v as i64))
    }
    fn serialize_i32(self, v: i32) -> Result<QueryValue, QueryValueSerError> {
        Ok(QueryValue::Int(v as i64))
    }
    fn serialize_i64(self, v: i64) -> Result<QueryValue, QueryValueSerError> {
        Ok(QueryValue::Int(v))
    }

    // `u8`/`u16`/`u32` can never exceed `i64::MAX`, so they always land in
    // `Value::Int` — matches `visit_i64` after msgpack's fixint re-encoding.
    fn serialize_u8(self, v: u8) -> Result<QueryValue, QueryValueSerError> {
        Ok(QueryValue::Int(v as i64))
    }
    fn serialize_u16(self, v: u16) -> Result<QueryValue, QueryValueSerError> {
        Ok(QueryValue::Int(v as i64))
    }
    fn serialize_u32(self, v: u32) -> Result<QueryValue, QueryValueSerError> {
        Ok(QueryValue::Int(v as i64))
    }
    // `u64` follows `ValueVisitor::visit_u64`'s "Unified u64 contract": values
    // that fit in `i64` decode as a plain `Int`; values above `i64::MAX` promote
    // losslessly to `Big` (an arbitrary-precision `BigInt`) instead of silently
    // wrapping via `v as i64` (which sign-flips `u64::MAX` to `-1`). This keeps
    // parity with the MessagePack decode for huge counters
    // (`QueryStats::records_scanned` / `PaginationInfo::total_count` / …) that
    // legitimately exceed `i64::MAX`.
    fn serialize_u64(self, v: u64) -> Result<QueryValue, QueryValueSerError> {
        if v <= i64::MAX as u64 {
            Ok(QueryValue::Int(v as i64))
        } else {
            Ok(QueryValue::Big(BigInt::from(v)))
        }
    }

    fn serialize_f32(self, v: f32) -> Result<QueryValue, QueryValueSerError> {
        Ok(QueryValue::F64(v as f64))
    }
    fn serialize_f64(self, v: f64) -> Result<QueryValue, QueryValueSerError> {
        Ok(QueryValue::F64(v))
    }

    fn serialize_char(self, v: char) -> Result<QueryValue, QueryValueSerError> {
        // serde treats `char` as a length-1 string.
        Ok(QueryValue::Str(v.to_string()))
    }

    fn serialize_str(self, v: &str) -> Result<QueryValue, QueryValueSerError> {
        Ok(QueryValue::Str(v.to_owned()))
    }

    fn serialize_bytes(self, v: &[u8]) -> Result<QueryValue, QueryValueSerError> {
        // `QueryRecord::IdBytes(ByteBuf)` reaches here → `Value::Bin`, as a
        // msgpack `bin` token decodes.
        Ok(QueryValue::Bin(v.to_vec()))
    }

    // ── null-ish ────────────────────────────────────────────────────────────

    fn serialize_none(self) -> Result<QueryValue, QueryValueSerError> {
        Ok(QueryValue::Null)
    }

    fn serialize_some<T: ?Sized + Serialize>(
        self,
        value: &T,
    ) -> Result<QueryValue, QueryValueSerError> {
        value.serialize(QueryValueSerializer)
    }

    fn serialize_unit(self) -> Result<QueryValue, QueryValueSerError> {
        Ok(QueryValue::Null)
    }

    fn serialize_unit_struct(self, _name: &'static str) -> Result<QueryValue, QueryValueSerError> {
        Ok(QueryValue::Null)
    }

    fn serialize_unit_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
    ) -> Result<QueryValue, QueryValueSerError> {
        // A unit variant is its name. (`PlanType`'s variants reach here when
        // `explain` is present.)
        Ok(QueryValue::Str(variant.to_owned()))
    }

    // ── newtype ─────────────────────────────────────────────────────────────

    fn serialize_newtype_struct<T: ?Sized + Serialize>(
        self,
        _name: &'static str,
        value: &T,
    ) -> Result<QueryValue, QueryValueSerError> {
        // Transparent.
        value.serialize(QueryValueSerializer)
    }

    fn serialize_newtype_variant<T: ?Sized + Serialize>(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
        value: &T,
    ) -> Result<QueryValue, QueryValueSerError> {
        // `{ variant: inner }`.
        let mut map: TMap<String, QueryValue> = new_map_wc(1);
        map.insert(variant.to_owned(), value.serialize(QueryValueSerializer)?);
        Ok(QueryValue::Map(map))
    }

    // ── seq / tuple / tuple-struct ──────────────────────────────────────────

    fn serialize_seq(self, len: Option<usize>) -> Result<QvSeq, QueryValueSerError> {
        Ok(QvSeq {
            items: Vec::with_capacity(len.unwrap_or(0)),
        })
    }

    fn serialize_tuple(self, len: usize) -> Result<QvSeq, QueryValueSerError> {
        self.serialize_seq(Some(len))
    }

    fn serialize_tuple_struct(
        self,
        _name: &'static str,
        len: usize,
    ) -> Result<QvSeq, QueryValueSerError> {
        self.serialize_seq(Some(len))
    }

    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
        _len: usize,
    ) -> Result<Unreachable, QueryValueSerError> {
        Err(QueryValueSerError(format!(
            "QueryValueSerializer: tuple_variant `{variant}` is not supported"
        )))
    }

    // ── map / struct ────────────────────────────────────────────────────────

    fn serialize_map(self, len: Option<usize>) -> Result<QvMap, QueryValueSerError> {
        Ok(QvMap {
            pairs: Vec::with_capacity(len.unwrap_or(0)),
            pending_key: None,
        })
    }

    fn serialize_struct(
        self,
        _name: &'static str,
        len: usize,
    ) -> Result<QvMap, QueryValueSerError> {
        // Structs are maps keyed by field name.
        self.serialize_map(Some(len))
    }

    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
        _len: usize,
    ) -> Result<Unreachable, QueryValueSerError> {
        Err(QueryValueSerError(format!(
            "QueryValueSerializer: struct_variant `{variant}` is not supported"
        )))
    }
}

// ── seq builder ─────────────────────────────────────────────────────────────

struct QvSeq {
    items: Vec<QueryValue>,
}

impl SerializeSeq for QvSeq {
    type Ok = QueryValue;
    type Error = QueryValueSerError;

    fn serialize_element<T: ?Sized + Serialize>(
        &mut self,
        value: &T,
    ) -> Result<(), QueryValueSerError> {
        self.items.push(value.serialize(QueryValueSerializer)?);
        Ok(())
    }

    fn end(self) -> Result<QueryValue, QueryValueSerError> {
        Ok(QueryValue::List(self.items))
    }
}

impl SerializeTuple for QvSeq {
    type Ok = QueryValue;
    type Error = QueryValueSerError;

    fn serialize_element<T: ?Sized + Serialize>(
        &mut self,
        value: &T,
    ) -> Result<(), QueryValueSerError> {
        SerializeSeq::serialize_element(self, value)
    }

    fn end(self) -> Result<QueryValue, QueryValueSerError> {
        SerializeSeq::end(self)
    }
}

impl SerializeTupleStruct for QvSeq {
    type Ok = QueryValue;
    type Error = QueryValueSerError;

    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        value: &T,
    ) -> Result<(), QueryValueSerError> {
        SerializeSeq::serialize_element(self, value)
    }

    fn end(self) -> Result<QueryValue, QueryValueSerError> {
        SerializeSeq::end(self)
    }
}

// ── map / struct builder ────────────────────────────────────────────────────

struct QvMap {
    pairs: Vec<(String, QueryValue)>,
    pending_key: Option<String>,
}

impl QvMap {
    fn finish(self) -> QueryValue {
        let mut map: TMap<String, QueryValue> = new_map_wc(self.pairs.len());
        for (k, v) in self.pairs {
            map.insert(k, v);
        }
        QueryValue::Map(map)
    }
}

impl SerializeMap for QvMap {
    type Ok = QueryValue;
    type Error = QueryValueSerError;

    fn serialize_key<T: ?Sized + Serialize>(&mut self, key: &T) -> Result<(), QueryValueSerError> {
        let k = key.serialize(QueryValueSerializer)?;
        self.pending_key = Some(key_to_string(k)?);
        Ok(())
    }

    fn serialize_value<T: ?Sized + Serialize>(
        &mut self,
        value: &T,
    ) -> Result<(), QueryValueSerError> {
        let v = value.serialize(QueryValueSerializer)?;
        match self.pending_key.take() {
            Some(k) => {
                self.pairs.push((k, v));
                Ok(())
            }
            None => Err(QueryValueSerError(
                "QueryValueSerializer: serialize_value called before serialize_key".to_string(),
            )),
        }
    }

    fn end(self) -> Result<QueryValue, QueryValueSerError> {
        Ok(self.finish())
    }
}

impl SerializeStruct for QvMap {
    type Ok = QueryValue;
    type Error = QueryValueSerError;

    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), QueryValueSerError> {
        let v = value.serialize(QueryValueSerializer)?;
        self.pairs.push((key.to_owned(), v));
        Ok(())
    }

    fn skip_field(&mut self, _key: &'static str) -> Result<(), QueryValueSerError> {
        Ok(())
    }

    fn end(self) -> Result<QueryValue, QueryValueSerError> {
        Ok(self.finish())
    }
}

/// Convert a serialized map key into the `String` a `Value<String>` map
/// requires. String keys are field names/aliases; unsigned numeric keys are
/// the envelope keys the numeric wire records emit (`TypedReplyDto`'s reply
/// id, numeric `QueryRecord` envelopes) and are stringified. Any other key
/// type is a contract violation, not a runtime input.
fn key_to_string(k: QueryValue) -> Result<String, QueryValueSerError> {
    match k {
        QueryValue::Str(s) => Ok(s),
        QueryValue::Int(i) => Ok(i.to_string()),
        QueryValue::Big(b) => Ok(b.to_string()),
        other => Err(QueryValueSerError(format!(
            "QueryValueSerializer: map key must be a string or unsigned number, got {other:?}"
        ))),
    }
}

// ── unreachable variant builders ────────────────────────────────────────────

/// Placeholder for tuple/struct *variant* serialization — no converted type
/// produces one, so every method errors and a future type addition surfaces
/// loudly instead of silently emitting a wrong shape.
struct Unreachable;

impl ser::SerializeTupleVariant for Unreachable {
    type Ok = QueryValue;
    type Error = QueryValueSerError;

    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        _value: &T,
    ) -> Result<(), QueryValueSerError> {
        Err(QueryValueSerError(
            "QueryValueSerializer: SerializeTupleVariant reached (unreachable)".to_string(),
        ))
    }

    fn end(self) -> Result<QueryValue, QueryValueSerError> {
        Err(QueryValueSerError(
            "QueryValueSerializer: SerializeTupleVariant::end reached (unreachable)".to_string(),
        ))
    }
}

impl ser::SerializeStructVariant for Unreachable {
    type Ok = QueryValue;
    type Error = QueryValueSerError;

    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        _key: &'static str,
        _value: &T,
    ) -> Result<(), QueryValueSerError> {
        Err(QueryValueSerError(
            "QueryValueSerializer: SerializeStructVariant reached (unreachable)".to_string(),
        ))
    }

    fn end(self) -> Result<QueryValue, QueryValueSerError> {
        Err(QueryValueSerError(
            "QueryValueSerializer: SerializeStructVariant::end reached (unreachable)".to_string(),
        ))
    }
}
