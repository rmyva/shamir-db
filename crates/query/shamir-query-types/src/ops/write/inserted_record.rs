//! Write-result record wrapper; no numeric wire representation.

use serde::de::Deserializer;
use serde::ser::Serializer;
use serde::{Deserialize, Serialize};
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::QueryValue;

/// A single record returned inside [`WriteResult`](super::WriteResult).
///
/// `InsertedRecord` has no numeric wire representation: both serialization
/// and deserialization refuse with a fixed typed serde error.
///
/// * `id` — optional record id surfaced as the synthetic `_id` field via
///   `get_value_owned`. Used by UPDATE-RETURNING and SET-UPDATE where the
///   wire result carries no `_id`.
#[derive(Debug, Clone)]
pub struct InsertedRecord {
    /// Optional record id. When `Some`, `get_value_owned` returns it as the
    /// synthetic `_id`.
    pub id: Option<RecordId>,
    /// The record's field data as a `QueryValue` (typically a `Map`).
    pub fields: QueryValue,
}

// ── Serialize ──────────────────────────────────────────────────────────────

impl Serialize for InsertedRecord {
    fn serialize<S: Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
        Err(serde::ser::Error::custom(
            "InsertedRecord requires numeric wire encoding",
        ))
    }
}

// ── Deserialize ────────────────────────────────────────────────────────────

impl<'de> Deserialize<'de> for InsertedRecord {
    fn deserialize<D: Deserializer<'de>>(_: D) -> Result<Self, D::Error> {
        Err(serde::de::Error::custom(
            "InsertedRecord requires numeric wire encoding",
        ))
    }
}

// ── Accessors ──────────────────────────────────────────────────────────────

impl InsertedRecord {
    /// Look up a field by name and return an owned `QueryValue`.
    ///
    /// Zero-allocation lookup into the `QueryValue::Map`. The synthetic `_id`
    /// field (stored separately in `id: Option<RecordId>`) is returned as a
    /// `QueryValue::Str` from `id` when present.
    pub fn get_value_owned(&self, key: &str) -> Option<QueryValue> {
        if key == "_id" {
            if let Some(id) = &self.id {
                return Some(QueryValue::Str(id.to_string()));
            }
            return self.fields.get(key).cloned();
        }
        self.fields.get(key).cloned()
    }
}

// ── PartialEq (for tests) ──────────────────────────────────────────────────

impl PartialEq for InsertedRecord {
    fn eq(&self, other: &Self) -> bool {
        // Compare id and fields directly.  Fields are IndexMap-backed so map
        // equality is key-set + value equality (insertion order independent).
        self.id == other.id && self.fields == other.fields
    }
}
