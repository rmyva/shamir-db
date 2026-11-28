//! Narrow WIRE-DICT-2a serializer adapter prototype. Production wire paths remain unchanged.

use serde::ser::{SerializeMap, SerializeStruct, SerializeStructVariant, SerializeTupleVariant};
use serde::{Serialize, Serializer};

struct IndexedKeys<S>(S);

struct IndexedValue<'a, T: ?Sized>(&'a T);
impl<T: Serialize + ?Sized> Serialize for IndexedValue<'_, T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(IndexedKeys(serializer))
    }
}

struct IndexedTupleVariant<M>(M);
impl<M: SerializeTupleVariant> SerializeTupleVariant for IndexedTupleVariant<M> {
    type Ok = M::Ok;
    type Error = M::Error;
    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Self::Error> {
        self.0.serialize_field(&IndexedValue(value))
    }
    fn end(self) -> Result<Self::Ok, Self::Error> {
        self.0.end()
    }
}

struct IndexedStructVariant<M>(M);
impl<M: SerializeStructVariant> SerializeStructVariant for IndexedStructVariant<M> {
    type Ok = M::Ok;
    type Error = M::Error;
    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), Self::Error> {
        self.0.serialize_field(key, &IndexedValue(value))
    }
    fn skip_field(&mut self, key: &'static str) -> Result<(), Self::Error> {
        self.0.skip_field(key)
    }
    fn end(self) -> Result<Self::Ok, Self::Error> {
        self.0.end()
    }
}

struct IndexedStruct<M>(M, u64);

impl<M: SerializeMap> SerializeStruct for IndexedStruct<M> {
    type Ok = M::Ok;
    type Error = M::Error;

    fn serialize_field<V: Serialize + ?Sized>(
        &mut self,
        _key: &'static str,
        value: &V,
    ) -> Result<(), Self::Error> {
        let key = self.1;
        self.1 += 1;
        self.0.serialize_entry(&key, &IndexedValue(value))
    }

    fn skip_field(&mut self, _key: &'static str) -> Result<(), Self::Error> {
        self.1 += 1;
        Ok(())
    }

    fn end(self) -> Result<Self::Ok, Self::Error> {
        self.0.end()
    }
}

impl<S: Serializer> Serializer for IndexedKeys<S> {
    type Ok = S::Ok;
    type Error = S::Error;
    type SerializeSeq = S::SerializeSeq;
    type SerializeTuple = S::SerializeTuple;
    type SerializeTupleStruct = S::SerializeTupleStruct;
    type SerializeTupleVariant = IndexedTupleVariant<S::SerializeTupleVariant>;
    type SerializeMap = S::SerializeMap;
    type SerializeStruct = IndexedStruct<S::SerializeMap>;
    type SerializeStructVariant = IndexedStructVariant<S::SerializeStructVariant>;

    fn serialize_bool(self, v: bool) -> Result<Self::Ok, Self::Error> {
        self.0.serialize_bool(v)
    }
    fn serialize_i8(self, v: i8) -> Result<Self::Ok, Self::Error> {
        self.0.serialize_i8(v)
    }
    fn serialize_i16(self, v: i16) -> Result<Self::Ok, Self::Error> {
        self.0.serialize_i16(v)
    }
    fn serialize_i32(self, v: i32) -> Result<Self::Ok, Self::Error> {
        self.0.serialize_i32(v)
    }
    fn serialize_i64(self, v: i64) -> Result<Self::Ok, Self::Error> {
        self.0.serialize_i64(v)
    }
    fn serialize_i128(self, v: i128) -> Result<Self::Ok, Self::Error> {
        self.0.serialize_i128(v)
    }
    fn serialize_u8(self, v: u8) -> Result<Self::Ok, Self::Error> {
        self.0.serialize_u8(v)
    }
    fn serialize_u16(self, v: u16) -> Result<Self::Ok, Self::Error> {
        self.0.serialize_u16(v)
    }
    fn serialize_u32(self, v: u32) -> Result<Self::Ok, Self::Error> {
        self.0.serialize_u32(v)
    }
    fn serialize_u64(self, v: u64) -> Result<Self::Ok, Self::Error> {
        self.0.serialize_u64(v)
    }
    fn serialize_u128(self, v: u128) -> Result<Self::Ok, Self::Error> {
        self.0.serialize_u128(v)
    }
    fn serialize_f32(self, v: f32) -> Result<Self::Ok, Self::Error> {
        self.0.serialize_f32(v)
    }
    fn serialize_f64(self, v: f64) -> Result<Self::Ok, Self::Error> {
        self.0.serialize_f64(v)
    }
    fn serialize_char(self, v: char) -> Result<Self::Ok, Self::Error> {
        self.0.serialize_char(v)
    }
    fn serialize_str(self, v: &str) -> Result<Self::Ok, Self::Error> {
        self.0.serialize_str(v)
    }
    fn serialize_bytes(self, v: &[u8]) -> Result<Self::Ok, Self::Error> {
        self.0.serialize_bytes(v)
    }
    fn serialize_none(self) -> Result<Self::Ok, Self::Error> {
        self.0.serialize_none()
    }
    fn serialize_some<T: Serialize + ?Sized>(self, v: &T) -> Result<Self::Ok, Self::Error> {
        self.0.serialize_some(&IndexedValue(v))
    }
    fn serialize_unit(self) -> Result<Self::Ok, Self::Error> {
        self.0.serialize_unit()
    }
    fn serialize_unit_struct(self, n: &'static str) -> Result<Self::Ok, Self::Error> {
        self.0.serialize_unit_struct(n)
    }
    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        n: &'static str,
        v: &T,
    ) -> Result<Self::Ok, Self::Error> {
        self.0.serialize_newtype_struct(n, &IndexedValue(v))
    }
    fn serialize_seq(self, n: Option<usize>) -> Result<Self::SerializeSeq, Self::Error> {
        self.0.serialize_seq(n)
    }
    fn serialize_tuple(self, n: usize) -> Result<Self::SerializeTuple, Self::Error> {
        self.0.serialize_tuple(n)
    }
    fn serialize_tuple_struct(
        self,
        name: &'static str,
        n: usize,
    ) -> Result<Self::SerializeTupleStruct, Self::Error> {
        self.0.serialize_tuple_struct(name, n)
    }
    fn serialize_map(self, n: Option<usize>) -> Result<Self::SerializeMap, Self::Error> {
        self.0.serialize_map(n)
    }

    fn serialize_struct(
        self,
        _name: &'static str,
        len: usize,
    ) -> Result<Self::SerializeStruct, Self::Error> {
        Ok(IndexedStruct(self.0.serialize_map(Some(len))?, 0))
    }

    fn serialize_unit_variant(
        self,
        _name: &'static str,
        index: u32,
        _variant: &'static str,
    ) -> Result<Self::Ok, Self::Error> {
        let mut map = self.0.serialize_map(Some(1))?;
        map.serialize_entry(&index, &())?;
        map.end()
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
        name: &'static str,
        index: u32,
        variant: &'static str,
        len: usize,
    ) -> Result<Self::SerializeTupleVariant, Self::Error> {
        Ok(IndexedTupleVariant(
            self.0.serialize_tuple_variant(name, index, variant, len)?,
        ))
    }

    fn serialize_struct_variant(
        self,
        name: &'static str,
        index: u32,
        variant: &'static str,
        len: usize,
    ) -> Result<Self::SerializeStructVariant, Self::Error> {
        Ok(IndexedStructVariant(
            self.0.serialize_struct_variant(name, index, variant, len)?,
        ))
    }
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

fn indexed<T: Serialize>(value: &T) -> Vec<u8> {
    let mut serializer = rmp_serde::Serializer::new(Vec::new());
    value.serialize(IndexedKeys(&mut serializer)).unwrap();
    serializer.into_inner()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[test]
fn indexed_serializer_adapter_counts_skipped_fields() {
    // Catches an adapter that omits the skip_field increment and mislabels `last` as id 1.
    let bytes = indexed(&SkipOracle {
        first: "a",
        omitted: None,
        last: "z",
    });
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../test-vectors/wire-dict-spike.json"
    ))
    .unwrap();
    let actual = hex(&bytes);
    assert_eq!(
        Some(actual.as_str()),
        fixture["generated_oracles"]["indexed_fields_skip_gap"].as_str()
    );
}

#[test]
fn indexed_serializer_adapter_rewrites_unit_and_newtype_variant_callbacks() {
    // Catches a wrapper that indexes only unit variants or only payload variants.
    let fixtures: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../test-vectors/wire-dict-spike.json"
    ))
    .unwrap();
    let unit_hex = hex(&indexed(&VariantOracle::Unit));
    let payload_hex = hex(&indexed(&VariantOracle::Payload("x".into())));
    assert_eq!(
        Some(unit_hex.as_str()),
        fixtures["generated_oracles"]["unit_variant_map"].as_str()
    );
    assert_eq!(
        Some(payload_hex.as_str()),
        fixtures["generated_oracles"]["newtype_variant_map"].as_str()
    );
}

fn root_header(bytes: &[u8]) -> Option<(u32, u64)> {
    let (&map, rest) = bytes.split_first()?;
    let (len, rest) = match map {
        0x80..=0x8f => (u32::from(map & 15), rest),
        0xde if rest.len() >= 2 => (u16::from_be_bytes([rest[0], rest[1]]) as u32, &rest[2..]),
        0xdf if rest.len() >= 4 => (u32::from_be_bytes(rest[..4].try_into().ok()?), &rest[4..]),
        _ => return None,
    };
    let (&marker, key) = rest.split_first()?;
    let id = match marker {
        0x00..=0x7f => u64::from(marker),
        0xcc if !key.is_empty() => u64::from(key[0]),
        0xcd if key.len() >= 2 => u64::from(u16::from_be_bytes(key[..2].try_into().ok()?)),
        0xce if key.len() >= 4 => u64::from(u32::from_be_bytes(key[..4].try_into().ok()?)),
        0xcf if key.len() >= 8 => u64::from_be_bytes(key[..8].try_into().ok()?),
        _ => return None,
    };
    Some((len, id))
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
    // Catches a permissive identifier visitor or a sequence path that bypasses identifiers.
    assert!(strict_struct_header(&[0x81, 0x00, 0x01]));
    assert!(!strict_struct_header(&[0x81, 0xa1, b'x', 0x01]));
    assert!(!strict_struct_header(&[0x92, 0x01, 0x02]));
    assert!(!strict_struct_header(&[0x81, 0xff, 0x01]));
}

fn is_numeric_unit_root(bytes: &[u8], expected_id: u64) -> bool {
    let Some((1, id)) = root_header(bytes) else {
        return false;
    };
    id == expected_id && bytes.last() == Some(&0xc0)
}

#[test]
fn root_grammar_checks_map_length_key_type_and_unit_payload() {
    // Catches bare-unit acceptance, non-map roots, empty/multi-entry roots, and signed keys.
    assert!(is_numeric_unit_root(&[0x81, 0, 0xc0], 0));
    assert!(!is_numeric_unit_root(&[0x81, 0xff, 0xc0], 0));
    assert!(!is_numeric_unit_root(&[0x80], 0));
    assert!(!is_numeric_unit_root(&[0x82, 0, 0xc0, 1, 0xc0], 0));
    assert!(!is_numeric_unit_root(&[0], 0));
    assert!(!is_numeric_unit_root(&[0x81, 0, 1], 0));
}
