#![allow(deprecated)]

use crate::core::interner::InternerKey;
use crate::types::common::{new_map, new_map_wc, new_set, TMap, TSet};
use crate::types::value_error::ValueError;
use bytes::Bytes;
use num_bigint::BigInt;
use rust_decimal::Decimal;
use rustc_hash::FxHasher;
use serde::de::{self, DeserializeOwned, Deserializer, MapAccess, SeqAccess, Visitor};
use serde::ser::{SerializeMap, SerializeSeq, Serializer};
use serde::{Deserialize, Serialize};
use std::any::TypeId;
use std::cmp::Ord;
use std::fmt::{self, Debug};
use std::hash::{Hash, Hasher};
use std::io::Cursor;
use std::str::FromStr;

/// User-facing value type with string keys
///
/// Deprecated alias for `Value<String>`, the same underlying type as
/// `QueryValue`; it is not a separate type. Prefer `QueryValue` in new code.
#[deprecated(
    since = "0.1.0",
    note = "UserValue is a deprecated alias for QueryValue; prefer QueryValue in new code."
)]
pub type UserValue = Value<String>;
pub type QueryValue = Value<String>;
pub type InnerValue = Value<InternerKey>;

#[derive(Debug, Clone)]
pub enum Value<Key: Eq + Hash + Ord + Clone + Serialize + Debug> {
    Null,
    Bool(bool),
    Int(i64),
    F64(f64),
    Dec(Decimal),
    Big(BigInt),
    Str(String),
    Bin(Vec<u8>),
    List(Vec<Value<Key>>),
    Set(TSet<Value<Key>>),
    Map(TMap<Key, Value<Key>>),
}

impl<Key: Eq + Hash + Ord + Clone + Serialize + for<'de> Deserialize<'de> + Debug + 'static>
    Value<Key>
{
    /// Serializes the `Value` into `Bytes` using MessagePack.
    pub fn to_bytes(&self) -> Result<Bytes, rmp_serde::encode::Error> {
        rmp_serde::to_vec(self).map(Bytes::from)
    }

    /// Deserializes bytes into a `Value` using MessagePack, refusing
    /// trailing bytes after the complete value.
    pub fn from_bytes(bytes: impl AsRef<[u8]>) -> Result<Self, rmp_serde::decode::Error> {
        strict_msgpack_decode(bytes.as_ref())
    }
}

/// Strictly deserializes one MessagePack value from `bytes`, refusing
/// trailing bytes after it.
fn strict_msgpack_decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, rmp_serde::decode::Error> {
    let mut de = rmp_serde::Deserializer::new(Cursor::new(bytes));
    let value = serde::Deserialize::deserialize(&mut de)?;
    if de.position() != bytes.len() as u64 {
        return Err(rmp_serde::decode::Error::Syntax(
            "trailing bytes after the complete MessagePack value".to_string(),
        ));
    }
    Ok(value)
}

impl<Key: Eq + Hash + Ord + Clone + Serialize + Debug> Serialize for Value<Key> {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match self {
            Value::Null => serializer.serialize_unit(),
            Value::Bool(b) => serializer.serialize_bool(*b),
            Value::Int(i) => serializer.serialize_i64(*i),
            Value::F64(f) => serializer.serialize_f64(*f),
            Value::Dec(d) => serializer.serialize_str(&d.to_string()),
            Value::Big(b) => match unsigned_above_i64(b) {
                Some(n) => serializer.serialize_u64(n),
                None => serializer.serialize_str(&b.to_string()),
            },
            Value::Str(s) => serializer.serialize_str(s),
            Value::Bin(b) => serializer.serialize_bytes(b),
            Value::List(l) => {
                let mut seq = serializer.serialize_seq(Some(l.len()))?;
                for element in l {
                    seq.serialize_element(element)?;
                }
                seq.end()
            }
            Value::Set(s) => {
                let mut seq = serializer.serialize_seq(Some(s.len()))?;
                for element in s {
                    seq.serialize_element(element)?;
                }
                seq.end()
            }
            Value::Map(m) => {
                let mut map = serializer.serialize_map(Some(m.len()))?;
                for (k, v) in m {
                    map.serialize_entry(k, v)?;
                }
                map.end()
            }
        }
    }
}

/// `b` as the unsigned integer above `i64::MAX` it holds, if it is one. Such a
/// value has one form, the msgpack uint64 a decode reads it from. Any other
/// `Big` is written as its decimal string.
pub(crate) fn unsigned_above_i64(b: &BigInt) -> Option<u64> {
    u64::try_from(b).ok().filter(|n| *n > i64::MAX as u64)
}

fn parse_key_prefix(key: &str) -> (Option<&str>, &str) {
    if let Some((prefix, rest)) = key.split_once(':') {
        (Some(prefix), rest)
    } else {
        (None, key)
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum BigIntSource {
    Str(String),
    Int(i64),
    Uint(u64),
}

/// Maximum pre-allocation cap for visitor `Vec::with_capacity`.
///
/// A MessagePack array/map header can declare a huge element count,
/// driving `Vec::with_capacity(size_hint)` to multi-GB / abort.
/// The Vec still grows on demand for legit large inputs beyond this cap.
const SANE_PREALLOC_CAP: usize = 4096;

/// Legacy typed-prefix decode boundary (RV-WASM-HOST-B1A78B5B).
///
/// The default `Value<String>` deserialization preserves map keys verbatim.
/// This newtype is the ONLY opt-in path that still interprets the legacy
/// typed key prefixes (`i:` `u:` `float:` `dec:` `big:` `arr:` `set:`),
/// kept for the legacy test fixtures that pin that contract. The legacy
/// interpretation is recursive: it applies at EVERY nesting depth on this
/// boundary (nested maps, lists, and sets are decoded via `LegacyValue`).
#[derive(Debug, Clone, PartialEq)]
pub struct LegacyPrefixed(pub Value<String>);

impl<'de> Deserialize<'de> for LegacyPrefixed {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer
            .deserialize_any(ValueVisitor::<String, true>(std::marker::PhantomData))
            .map(LegacyPrefixed)
    }
}

impl LegacyPrefixed {
    /// Deserializes legacy prefixed-key MessagePack bytes, refusing
    /// trailing bytes after the complete value.
    pub fn from_bytes(bytes: impl AsRef<[u8]>) -> Result<Value<String>, rmp_serde::decode::Error> {
        strict_msgpack_decode::<LegacyPrefixed>(bytes.as_ref()).map(|p| p.0)
    }
}

/// Wrapper that keeps the legacy typed-prefix interpretation active for
/// nested values at any depth inside a `LegacyPrefixed` boundary.
struct LegacyValue<K: Eq + Hash + Ord + Clone + Serialize + Debug>(Value<K>);

impl<'de, Key> Deserialize<'de> for LegacyValue<Key>
where
    Key: Deserialize<'de> + Eq + Hash + Ord + Clone + Serialize + Debug + 'static,
{
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer
            .deserialize_any(ValueVisitor::<Key, true>(std::marker::PhantomData))
            .map(LegacyValue)
    }
}

struct ValueVisitor<K, const LEGACY: bool>(std::marker::PhantomData<K>);

impl<'de, Key, const LEGACY: bool> Visitor<'de> for ValueVisitor<Key, LEGACY>
where
    Key: Deserialize<'de> + Eq + Hash + Ord + Clone + Serialize + Debug + 'static,
{
    type Value = Value<Key>;

    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str("any valid SHAMIR value")
    }

    fn visit_bool<E>(self, value: bool) -> Result<Self::Value, E> {
        Ok(Value::Bool(value))
    }
    fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E> {
        Ok(Value::Int(value))
    }
    fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E> {
        // Unified u64 contract: values that fit in `i64` decode as a plain
        // `Int`; values above `i64::MAX` promote losslessly to `Big` (an
        // arbitrary-precision `BigInt`) instead of silently wrapping via
        // `value as i64` (which sign-flips `u64::MAX` to `-1`). This visitor is
        // generic over `Key`, so it governs BOTH `UserValue`/`QueryValue`
        // (`Key=String`) and `InnerValue` (`Key=InternerKey`), including the
        // `InnerValue::from_bytes` storage-decode path.
        if value <= i64::MAX as u64 {
            Ok(Value::Int(value as i64))
        } else {
            Ok(Value::Big(BigInt::from(value)))
        }
    }
    fn visit_f64<E>(self, value: f64) -> Result<Self::Value, E> {
        Ok(Value::F64(value))
    }
    fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        Ok(Value::Str(value.to_owned()))
    }
    fn visit_string<E>(self, value: String) -> Result<Self::Value, E> {
        Ok(Value::Str(value))
    }
    fn visit_bytes<E>(self, value: &[u8]) -> Result<Self::Value, E> {
        Ok(Value::Bin(value.to_vec()))
    }
    fn visit_byte_buf<E>(self, value: Vec<u8>) -> Result<Self::Value, E> {
        Ok(Value::Bin(value))
    }
    fn visit_none<E>(self) -> Result<Self::Value, E> {
        Ok(Value::Null)
    }
    fn visit_some<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_any(self)
    }
    fn visit_unit<E>(self) -> Result<Self::Value, E> {
        Ok(Value::Null)
    }

    fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
    where
        A: SeqAccess<'de>,
    {
        let mut list = Vec::with_capacity(seq.size_hint().unwrap_or(0).min(SANE_PREALLOC_CAP));
        if LEGACY {
            // Inside a `LegacyPrefixed` boundary, list elements must keep the
            // typed-prefix interpretation too (RV-WASM-HOST-B1A78B5B);
            // plain `seq.next_element::<Value<Key>>()` would decode them with
            // LEGACY=false.
            while let Some(elem) = seq.next_element::<LegacyValue<Key>>()? {
                list.push(elem.0);
            }
        } else {
            while let Some(elem) = seq.next_element::<Value<Key>>()? {
                list.push(elem);
            }
        }
        Ok(Value::List(list))
    }

    fn visit_map<M>(self, mut map: M) -> Result<Self::Value, M::Error>
    where
        M: MapAccess<'de>,
    {
        // For InnerValue (Key=u64) or other non-string keys, use direct deserialization.
        if TypeId::of::<Key>() != TypeId::of::<String>() {
            let mut inner_map = new_map_wc(map.size_hint().unwrap_or(0).min(SANE_PREALLOC_CAP));
            while let Some((key, value)) = map.next_entry::<Key, Value<Key>>()? {
                insert_strict::<Key, M>(&mut inner_map, key, value)?;
            }
            return Ok(Value::Map(inner_map));
        }

        // Legacy boundary only (RV-WASM-HOST-B1A78B5B): typed-prefix
        // interpretation applies solely via `LegacyPrefixed`; the default
        // String-key decode preserves map keys verbatim so ordinary guest
        // values like { "i:count": 7 } keep their literal keys.
        if LEGACY {
            return visit_map_legacy::<Key, M>(map);
        }

        let mut inner_map = new_map_wc(map.size_hint().unwrap_or(0).min(SANE_PREALLOC_CAP));
        while let Some((key, value)) = map.next_entry::<Key, Value<Key>>()? {
            insert_strict::<Key, M>(&mut inner_map, key, value)?;
        }
        Ok(Value::Map(inner_map))
    }
}

/// Inserts `key` into `map`, refusing a duplicate key with a typed decode
/// error (persisted and untrusted bytes must be STRICT: a duplicate map
/// member must never silently collapse or override).
fn insert_strict<'de, Key, M>(
    map: &mut TMap<Key, Value<Key>>,
    key: Key,
    value: Value<Key>,
) -> Result<(), M::Error>
where
    Key: Eq + Hash + Ord + Clone + Serialize + Debug,
    M: MapAccess<'de>,
{
    if map.contains_key(&key) {
        return Err(de::Error::custom(format!("duplicate map key: {key:?}")));
    }
    map.insert(key, value);
    Ok(())
}

/// Legacy typed-prefix map decode (only reachable via `LegacyPrefixed`).
fn visit_map_legacy<'de, Key, M>(mut map: M) -> Result<Value<Key>, M::Error>
where
    Key: Deserialize<'de> + Eq + Hash + Ord + Clone + Serialize + Debug + 'static,
    M: MapAccess<'de>,
{
    let mut inner_map = new_map_wc(map.size_hint().unwrap_or(0).min(SANE_PREALLOC_CAP));
    let mut seen_keys = new_set();
    while let Some(key_str) = map.next_key::<String>()? {
        let (prefix, real_key) = parse_key_prefix(&key_str);

        let value = match prefix {
            Some("i") => map.next_value::<i64>().map(Value::Int)?,
            Some("u") => {
                // Same `<= i64::MAX` → `Int` / else → `Big` contract as
                // `visit_u64` (fix FG-1), reusing this file's established
                // `BigInt::from(_)` construction idiom (see the `Some("big")`
                // branch below).
                map.next_value::<u64>().map(|v| {
                    if v <= i64::MAX as u64 {
                        Value::Int(v as i64)
                    } else {
                        Value::Big(BigInt::from(v))
                    }
                })?
            }
            Some("float") => map.next_value::<f64>().map(Value::F64)?,
            Some("dec") => {
                let s: String = map.next_value()?;
                // validation-only; parsed value not retained
                if s.contains('_') {
                    return Err(de::Error::custom("a number has no `_`"));
                }
                let _ = Decimal::from_str(&s).map_err(de::Error::custom)?;
                Value::Str(s)
            }
            Some("big") => {
                let source: BigIntSource = map.next_value()?;
                let s = match source {
                    BigIntSource::Str(s) => {
                        // validation-only; parsed value not retained
                        if s.contains('_') {
                            return Err(de::Error::custom("a number has no `_`"));
                        }
                        let _ = BigInt::from_str(&s).map_err(de::Error::custom)?;
                        s
                    }
                    BigIntSource::Int(i) => BigInt::from(i).to_string(),
                    BigIntSource::Uint(u) => BigInt::from(u).to_string(),
                };
                Value::Str(s)
            }
            Some("arr") => Value::List(
                map.next_value::<Vec<LegacyValue<Key>>>()?
                    .into_iter()
                    .map(|v| v.0)
                    .collect(),
            ),
            Some("set") => Value::Set(
                map.next_value::<Vec<LegacyValue<Key>>>()?
                    .into_iter()
                    .map(|v| v.0)
                    .collect(),
            ),
            None => {
                let val: LegacyValue<Key> = map.next_value()?;
                refuse_duplicate_legacy_key::<M::Error>(&mut seen_keys, &key_str)?;
                let map_key = Key::deserialize(de::IntoDeserializer::into_deserializer(key_str))?;
                inner_map.insert(map_key, val.0);
                continue;
            }
            Some(_) => {
                // Unknown prefix — treat the full original key as a
                // plain field name (supports user data with colons,
                // e.g. "xml:lang", "urn:isbn:...").
                let val: LegacyValue<Key> = map.next_value()?;
                refuse_duplicate_legacy_key::<M::Error>(&mut seen_keys, &key_str)?;
                let map_key =
                    Key::deserialize(de::IntoDeserializer::into_deserializer(key_str.clone()))?;
                inner_map.insert(map_key, val.0);
                continue;
            }
        };

        refuse_duplicate_legacy_key::<M::Error>(&mut seen_keys, real_key)?;
        let map_key = Key::deserialize(de::IntoDeserializer::into_deserializer(real_key))?;
        inner_map.insert(map_key, value);
    }
    Ok(Value::Map(inner_map))
}

/// Refuses a duplicate legacy-boundary map key (the wire key string). The
/// generic is directly the deserializer ERROR type (not the `MapAccess`),
/// so it is unambiguously inferrable at every call site.
fn refuse_duplicate_legacy_key<E: de::Error>(seen: &mut TSet<String>, key: &str) -> Result<(), E> {
    if !seen.insert(key.to_owned()) {
        return Err(E::custom(format!("duplicate map key: {key}")));
    }
    Ok(())
}

impl<'de, Key> Deserialize<'de> for Value<Key>
where
    Key: Deserialize<'de> + Eq + Hash + Ord + Clone + Serialize + Debug + 'static,
{
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_any(ValueVisitor::<Key, false>(std::marker::PhantomData))
    }
}

impl<Key: Eq + Hash + Ord + Clone + Serialize + Debug> PartialEq for Value<Key> {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Value::Null, Value::Null) => true,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Int(a), Value::Int(b)) => a == b,
            (Value::F64(a), Value::F64(b)) => {
                if a.is_nan() && b.is_nan() {
                    true
                } else {
                    a == b
                }
            }
            (Value::Dec(a), Value::Dec(b)) => a == b,
            (Value::Big(a), Value::Big(b)) => a == b,
            (Value::Str(a), Value::Str(b)) => a == b,
            (Value::Bin(a), Value::Bin(b)) => a == b,
            (Value::List(a), Value::List(b)) => a == b,
            (Value::Set(a), Value::Set(b)) => a == b,
            (Value::Map(a), Value::Map(b)) => a == b,
            _ => false,
        }
    }
}

impl<Key: Eq + Hash + Ord + Clone + Serialize + Debug> Eq for Value<Key> {}

// ============================================================================
// Index and comparison impls for QueryValue (Value<String>)
// ============================================================================

/// Sentinel value returned when indexing into a non-map or missing key.
static QUERY_VALUE_NULL: std::sync::LazyLock<Value<String>> =
    std::sync::LazyLock::new(|| Value::Null);

impl std::ops::Index<&str> for Value<String> {
    type Output = Value<String>;

    fn index(&self, key: &str) -> &Self::Output {
        match self {
            Value::Map(m) => m.get(key).unwrap_or(&QUERY_VALUE_NULL),
            _ => &QUERY_VALUE_NULL,
        }
    }
}

impl std::ops::Index<usize> for Value<String> {
    type Output = Value<String>;

    fn index(&self, idx: usize) -> &Self::Output {
        match self {
            Value::List(l) => l.get(idx).unwrap_or(&QUERY_VALUE_NULL),
            _ => &QUERY_VALUE_NULL,
        }
    }
}

impl PartialEq<&str> for Value<String> {
    fn eq(&self, other: &&str) -> bool {
        matches!(self, Value::Str(s) if s == *other)
    }
}

impl PartialEq<str> for Value<String> {
    fn eq(&self, other: &str) -> bool {
        matches!(self, Value::Str(s) if s == other)
    }
}

impl PartialEq<bool> for Value<String> {
    fn eq(&self, other: &bool) -> bool {
        matches!(self, Value::Bool(b) if b == other)
    }
}

impl PartialEq<i64> for Value<String> {
    fn eq(&self, other: &i64) -> bool {
        matches!(self, Value::Int(i) if i == other)
    }
}

impl PartialEq<i32> for Value<String> {
    fn eq(&self, other: &i32) -> bool {
        matches!(self, Value::Int(i) if *i == *other as i64)
    }
}

impl PartialEq<f64> for Value<String> {
    fn eq(&self, other: &f64) -> bool {
        matches!(self, Value::F64(f) if f == other)
    }
}

impl Value<String> {
    /// Returns true if this value is Null.
    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }

    /// Returns the value as an object map, if it is a Map.
    pub fn as_object(&self) -> Option<&TMap<String, Value<String>>> {
        match self {
            Value::Map(m) => Some(m),
            _ => None,
        }
    }

    /// Returns the value as a list slice, if it is a List.
    pub fn as_array(&self) -> Option<&Vec<Value<String>>> {
        match self {
            Value::List(l) => Some(l),
            _ => None,
        }
    }

    /// Returns the value as a string slice, if it is a Str.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }

    /// Returns the value as an `i64`, if it is an `Int`.
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Value::Int(i) => Some(*i),
            _ => None,
        }
    }

    /// Returns the value as a `u64`, if it is an `Int` with a non-negative value.
    pub fn as_u64(&self) -> Option<u64> {
        match self {
            Value::Int(i) if *i >= 0 => Some(*i as u64),
            _ => None,
        }
    }

    /// Returns the value as a `bool`, if it is a `Bool`.
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            _ => None,
        }
    }

    /// Returns the value as an `f64`, if it is an `F64`.
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::F64(f) => Some(*f),
            _ => None,
        }
    }

    /// Looks up a key in a `Map` and returns a reference to the value.
    ///
    /// Returns `None` if this value is not a `Map` or the key is absent.
    pub fn get(&self, key: &str) -> Option<&Value<String>> {
        match self {
            Value::Map(m) => m.get(key),
            _ => None,
        }
    }

    /// Returns true if this value is a `Map`.
    pub fn is_map(&self) -> bool {
        matches!(self, Value::Map(_))
    }

    /// Returns true if this value is a `List`.
    pub fn is_list(&self) -> bool {
        matches!(self, Value::List(_))
    }

    // -----------------------------------------------------------------------
    // Default-fallback coercion
    // -----------------------------------------------------------------------

    /// Returns the string slice if this is a `Str`, otherwise returns
    /// `default`.
    pub fn as_str_or<'a>(&'a self, default: &'a str) -> &'a str {
        match self {
            Value::Str(s) => s.as_str(),
            _ => default,
        }
    }

    /// Returns the `i64` if this is an `Int`, otherwise returns `default`.
    pub fn as_i64_or(&self, default: i64) -> i64 {
        match self {
            Value::Int(i) => *i,
            _ => default,
        }
    }

    /// Returns the string slice if this is a `Str`, or a [`ValueError`] that
    /// names the field path and the actual type on failure.
    ///
    /// Use `path` to annotate the error message (e.g. `"user.name"`).  Pass
    /// an empty string when operating on the root value.
    pub fn require_str(&self, path: &str) -> Result<&str, ValueError> {
        match self {
            Value::Str(s) => Ok(s.as_str()),
            other => Err(ValueError::TypeMismatch {
                path: path.to_owned(),
                expected: "str",
                got: other.type_name(),
            }),
        }
    }

    /// Human-readable discriminant name (used in error messages).
    pub fn type_name(&self) -> &'static str {
        match self {
            Value::Null => "null",
            Value::Bool(_) => "bool",
            Value::Int(_) => "int",
            Value::F64(_) => "f64",
            Value::Dec(_) => "decimal",
            Value::Big(_) => "bigint",
            Value::Str(_) => "str",
            Value::Bin(_) => "bin",
            Value::List(_) => "list",
            Value::Set(_) => "set",
            Value::Map(_) => "map",
        }
    }

    // -----------------------------------------------------------------------
    // Path-based navigation
    // -----------------------------------------------------------------------

    /// Traverse a dotted path (e.g. `"user.address.city"`) and return an
    /// immutable reference to the target value.
    ///
    /// Returns `None` when:
    /// - any segment in the path does not exist, **or**
    /// - an intermediate node is not a `Map` (non-map intermediate is treated
    ///   as a miss, not an error).
    ///
    /// Use [`set_path`] for mutation and [`require_str`] / [`as_str_or`] for
    /// typed extraction after navigation.
    ///
    /// [`set_path`]: Self::set_path
    /// [`require_str`]: Self::require_str
    /// [`as_str_or`]: Self::as_str_or
    pub fn get_path(&self, path: &str) -> Option<&Value<String>> {
        let mut cur = self;
        for segment in path.split('.') {
            match cur {
                Value::Map(m) => cur = m.get(segment)?,
                _ => return None,
            }
        }
        Some(cur)
    }

    /// Traverse a dotted path and return a mutable reference to the target
    /// value.
    ///
    /// Returns `None` when any segment is absent or an intermediate node is
    /// not a `Map`.
    pub fn get_path_mut(&mut self, path: &str) -> Option<&mut Value<String>> {
        let mut cur = self;
        for segment in path.split('.') {
            match cur {
                Value::Map(m) => cur = m.get_mut(segment)?,
                _ => return None,
            }
        }
        Some(cur)
    }

    /// Traverse a dotted path and set the value at the leaf, creating
    /// intermediate `Map` nodes as needed.
    ///
    /// Returns the previous value at that path (`None` if the key was absent).
    ///
    /// # Errors
    ///
    /// Returns [`ValueError::NotAMap`] if any **existing** intermediate node
    /// is not a `Map` (i.e. the path tries to descend through a `Str`,
    /// `Int`, `List`, etc.).
    pub fn set_path(
        &mut self,
        path: &str,
        value: Value<String>,
    ) -> Result<Option<Value<String>>, ValueError> {
        let mut segments = path.split('.').peekable();
        let mut cur = self;
        let mut walked_len = 0;
        let mut first = true;

        loop {
            let segment = match segments.next() {
                Some(s) => s,
                None => {
                    // Empty path — replace self.
                    let prev = std::mem::replace(cur, value);
                    return Ok(Some(prev));
                }
            };

            walked_len += segment.len() + usize::from(!first);
            first = false;

            if segments.peek().is_none() {
                // Leaf: insert / replace.
                match cur {
                    Value::Map(m) => {
                        return Ok(m.insert(segment.to_owned(), value));
                    }
                    _ => {
                        return Err(ValueError::NotAMap {
                            path: path[..walked_len].trim_start_matches('.').to_owned(),
                        });
                    }
                }
            } else {
                // Intermediate: ensure we have a Map node to descend into.
                match cur {
                    Value::Map(m) => {
                        cur = m
                            .entry(segment.to_owned())
                            .or_insert_with(|| Value::Map(new_map()));
                    }
                    _ => {
                        return Err(ValueError::NotAMap {
                            path: path[..walked_len].trim_start_matches('.').to_owned(),
                        });
                    }
                }
            }
        }
    }
}

// ============================================================================
// Primitive → QueryValue conversions (ergonomic construction)
// ============================================================================

impl From<i64> for Value<String> {
    fn from(v: i64) -> Self {
        Value::Int(v)
    }
}

impl From<i32> for Value<String> {
    fn from(v: i32) -> Self {
        Value::Int(v as i64)
    }
}

impl From<u32> for Value<String> {
    fn from(v: u32) -> Self {
        Value::Int(v as i64)
    }
}

impl From<u64> for Value<String> {
    fn from(v: u64) -> Self {
        // Unified u64 contract (FG-1): promote to `Big` instead of wrapping
        // via `v as i64` for values above `i64::MAX`. This is the conversion a
        // Rust query-builder caller hits when constructing a literal from a
        // plain `u64` (e.g. `.value(some_u64)` sugar relying on
        // `Into<Value<String>>`).
        if v <= i64::MAX as u64 {
            Value::Int(v as i64)
        } else {
            Value::Big(BigInt::from(v))
        }
    }
}

const _: () = assert!(usize::BITS <= 64);

impl From<usize> for Value<String> {
    fn from(v: usize) -> Self {
        Value::<String>::from(v as u64)
    }
}

impl From<bool> for Value<String> {
    fn from(v: bool) -> Self {
        Value::Bool(v)
    }
}

impl From<f64> for Value<String> {
    fn from(v: f64) -> Self {
        Value::F64(v)
    }
}

impl From<String> for Value<String> {
    fn from(v: String) -> Self {
        Value::Str(v)
    }
}

impl From<&str> for Value<String> {
    fn from(v: &str) -> Self {
        Value::Str(v.to_owned())
    }
}

impl<Key: Eq + Hash + Ord + Clone + Serialize + Debug> Hash for Value<Key> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        std::mem::discriminant(self).hash(state);
        match self {
            Value::Null => {}
            Value::Bool(b) => b.hash(state),
            Value::Int(i) => i.hash(state),
            Value::F64(f) => {
                // `PartialEq` uses IEEE `==`, which folds -0.0 into +0.0 and
                // treats ALL NaN as equal regardless of bit pattern (see the
                // `Eq for Value` impl above), so `Hash` must canonicalize
                // both: NaN to a single bit pattern and -0.0 to +0.0's bits
                // -- otherwise two values that compare equal could hash to
                // different buckets, violating the `k1 == k2 => hash(k1) ==
                // hash(k2)` contract required by `HashSet`/`HashMap` (found
                // via a `distinct()` dedup regression: audit
                // 2026-07-06-perf-radical-o-notation finding 1.6 and card
                // RV-FUNCLIB-5FA455F7).
                if f.is_nan() {
                    f64::NAN.to_bits().hash(state);
                } else if *f == 0.0 {
                    0f64.to_bits().hash(state);
                } else {
                    f.to_bits().hash(state);
                }
            }
            Value::Dec(d) => d.hash(state),
            Value::Big(b) => b.hash(state),
            Value::Str(s) => s.hash(state),
            Value::Bin(b) => b.hash(state),
            Value::List(l) => l.hash(state),
            Value::Set(s) => {
                let mut xor_sum: u64 = 0;
                for v in s {
                    let mut hasher = FxHasher::default();
                    v.hash(&mut hasher);
                    xor_sum ^= hasher.finish();
                }
                xor_sum.hash(state);
            }
            Value::Map(m) => {
                // XOR approach - order-independent and no allocation
                let mut xor_sum: u64 = 0;
                for (k, v) in m {
                    let mut hasher = FxHasher::default();
                    k.hash(&mut hasher);
                    v.hash(&mut hasher);
                    xor_sum ^= hasher.finish();
                }
                xor_sum.hash(state);
            }
        }
    }
}
