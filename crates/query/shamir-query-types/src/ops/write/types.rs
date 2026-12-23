//! Write operation types.
//!
//! Core types for database write operations.

use serde::de::{Error as _, MapAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_bytes::ByteBuf;
use std::collections::BTreeSet;
use std::fmt;

use rmpv::Value as RmpvValue;

use crate::filter::{Filter, FilterValue};
use crate::read::filter::filter_enum::numeric_serde::NumericKeys;
use crate::read::FieldTarget;
use crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER;
use crate::wire::codec::serialize_indexed;
use crate::wire::preflight::raw_cursor::{walk_raw_body, RawCursorError};
use crate::write::insert_conflict::InsertConflict;
use crate::write::operand::{deserialize_write_dval, serialize_write_dval};
use crate::TableRef;

/// Design row 5: DML RETURNING projections accept only one-segment source
/// paths or supported record-identity targets — never dotted traversal or
/// an output-alias target (`{0:slot}`).
fn deserialize_returning_fields<'de, D>(
    deserializer: D,
) -> Result<Option<Vec<FieldTarget>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let fields = Option::<Vec<FieldTarget>>::deserialize(deserializer)?;
    if let Some(fields) = &fields {
        for target in fields {
            match target {
                FieldTarget::Source(path) if path.segments().len() == 1 => {}
                FieldTarget::RecordIdentity => {}
                FieldTarget::Source(_) => {
                    return Err(D::Error::custom(
                        "RETURNING projection accepts only one-segment field paths",
                    ))
                }
                FieldTarget::Output(_) => {
                    return Err(D::Error::custom(
                        "RETURNING projection does not accept output-alias targets",
                    ))
                }
            }
        }
    }
    Ok(fields)
}

/// Design row 5 (encode side mirrors the decode side): refuse multi-segment
/// Source paths and output-alias targets in DML RETURNING projections so the
/// serializers can no longer emit frames the decoders reject.
fn validate_returning_fields<E: serde::ser::Error>(
    fields: &Option<Vec<FieldTarget>>,
) -> Result<(), E> {
    if let Some(fields) = fields {
        for target in fields {
            match target {
                FieldTarget::Source(path) if path.segments().len() == 1 => {}
                FieldTarget::RecordIdentity => {}
                FieldTarget::Source(_) => {
                    return Err(E::custom(
                        "RETURNING projection accepts only one-segment field paths",
                    ))
                }
                FieldTarget::Output(_) => {
                    return Err(E::custom(
                        "RETURNING projection does not accept output-alias targets",
                    ))
                }
            }
        }
    }
    Ok(())
}

/// Internal decode shape shared by the three RETURNING selectors.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ReturningFieldsRepr {
    #[serde(default, deserialize_with = "deserialize_returning_fields")]
    fields: Option<Vec<FieldTarget>>,
}

impl From<ReturningFieldsRepr> for DeleteSelect {
    fn from(repr: ReturningFieldsRepr) -> Self {
        DeleteSelect {
            fields: repr.fields,
        }
    }
}

impl From<ReturningFieldsRepr> for InsertSelect {
    fn from(repr: ReturningFieldsRepr) -> Self {
        InsertSelect {
            fields: repr.fields,
        }
    }
}

// ============================================================================
// UPDATE / DELETE / INSERT SELECT TYPES
// ============================================================================

/// Mode for returning records from UPDATE operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UpdateReturnMode {
    /// Return all records that matched the filter.
    All,

    /// Return only records that were actually changed.
    #[default]
    Changed,

    /// Return only records that matched but were not changed.
    Unchanged,
}

impl Serialize for UpdateReturnMode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u32(match self {
            UpdateReturnMode::All => 0,
            UpdateReturnMode::Changed => 1,
            UpdateReturnMode::Unchanged => 2,
        })
    }
}

struct UpdateReturnModeVisitor;

impl<'de> Visitor<'de> for UpdateReturnModeVisitor {
    type Value = UpdateReturnMode;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("numeric update return mode identifier 0..=2")
    }

    fn visit_u8<E: serde::de::Error>(self, value: u8) -> Result<Self::Value, E> {
        self.visit_u64(u64::from(value))
    }

    fn visit_u16<E: serde::de::Error>(self, value: u16) -> Result<Self::Value, E> {
        self.visit_u64(u64::from(value))
    }

    fn visit_u32<E: serde::de::Error>(self, value: u32) -> Result<Self::Value, E> {
        self.visit_u64(u64::from(value))
    }

    fn visit_u64<E: serde::de::Error>(self, value: u64) -> Result<Self::Value, E> {
        match value {
            0 => Ok(UpdateReturnMode::All),
            1 => Ok(UpdateReturnMode::Changed),
            2 => Ok(UpdateReturnMode::Unchanged),
            _ => Err(E::custom("unknown update return mode identifier")),
        }
    }

    fn visit_u128<E: serde::de::Error>(self, value: u128) -> Result<Self::Value, E> {
        match u64::try_from(value) {
            Ok(value) => self.visit_u64(value),
            Err(_) => Err(E::custom("unknown update return mode identifier")),
        }
    }

    fn visit_i8<E: serde::de::Error>(self, _: i8) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }

    fn visit_i16<E: serde::de::Error>(self, _: i16) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }

    fn visit_i32<E: serde::de::Error>(self, _: i32) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }

    fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }

    fn visit_i128<E: serde::de::Error>(self, _: i128) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }

    fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }

    fn visit_borrowed_str<E: serde::de::Error>(self, _: &'de str) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }

    fn visit_string<E: serde::de::Error>(self, _: String) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }

    fn visit_bytes<E: serde::de::Error>(self, _: &[u8]) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }

    fn visit_borrowed_bytes<E: serde::de::Error>(self, _: &'de [u8]) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }

    fn visit_byte_buf<E: serde::de::Error>(self, _: Vec<u8>) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }
}

impl<'de> Deserialize<'de> for UpdateReturnMode {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(UpdateReturnModeVisitor)
    }
}

/// Configuration for selecting results from UPDATE operation.
///
/// `return_mode` selects which matched rows are returned (changed/unchanged/all);
/// `fields`, when present, restricts each returned row to the named fields
/// (a projection).
#[derive(Debug, Clone, PartialEq)]
pub struct UpdateSelect {
    pub return_mode: UpdateReturnMode,

    pub fields: Option<Vec<FieldTarget>>,
}

impl Serialize for UpdateSelect {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        validate_returning_fields::<S::Error>(&self.fields)?;
        #[derive(Serialize)]
        struct Repr<'a> {
            #[serde(default)]
            return_mode: UpdateReturnMode,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            fields: &'a Option<Vec<FieldTarget>>,
        }
        serialize_indexed(
            &Repr {
                return_mode: self.return_mode,
                fields: &self.fields,
            },
            serializer,
        )
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateSelectRepr {
    #[serde(default)]
    return_mode: UpdateReturnMode,
    #[serde(default, deserialize_with = "deserialize_returning_fields")]
    fields: Option<Vec<FieldTarget>>,
}

impl From<UpdateSelectRepr> for UpdateSelect {
    fn from(repr: UpdateSelectRepr) -> Self {
        UpdateSelect {
            return_mode: repr.return_mode,
            fields: repr.fields,
        }
    }
}

/// Configuration for returning records from DELETE operation.
///
/// DELETE has no "changed/unchanged" distinction — every matched row is
/// removed — so the only knob is whether to return rows at all (the mere
/// presence of `DeleteSelect` on [`DeleteOp`] opts in) and an optional
/// field projection.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DeleteSelect {
    pub fields: Option<Vec<FieldTarget>>,
}

impl Serialize for DeleteSelect {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        validate_returning_fields::<S::Error>(&self.fields)?;
        #[derive(Serialize)]
        struct Repr<'a> {
            #[serde(default, skip_serializing_if = "Option::is_none")]
            fields: &'a Option<Vec<FieldTarget>>,
        }
        serialize_indexed(
            &Repr {
                fields: &self.fields,
            },
            serializer,
        )
    }
}

/// Optional projection applied to records returned from INSERT.
///
/// Mirrors the `fields` half of [`UpdateSelect`] / [`DeleteSelect`]. INSERT
/// has no row-filtering mode — every inserted row is returned when the
/// caller asks for results — so only the projection is configurable. The
/// mere presence of an `InsertSelect` on [`InsertOp`] is a no-op marker
/// (records already come back by default via `return_result`); it only
/// matters when `fields` is set.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct InsertSelect {
    pub fields: Option<Vec<FieldTarget>>,
}

impl Serialize for InsertSelect {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        validate_returning_fields::<S::Error>(&self.fields)?;
        #[derive(Serialize)]
        struct Repr<'a> {
            #[serde(default, skip_serializing_if = "Option::is_none")]
            fields: &'a Option<Vec<FieldTarget>>,
        }
        serialize_indexed(
            &Repr {
                fields: &self.fields,
            },
            serializer,
        )
    }
}

impl<'de> Deserialize<'de> for UpdateSelect {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        UpdateSelectRepr::deserialize(NumericKeys::new(deserializer)).map(Self::from)
    }
}

impl<'de> Deserialize<'de> for DeleteSelect {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        ReturningFieldsRepr::deserialize(NumericKeys::new(deserializer)).map(Self::from)
    }
}

impl<'de> Deserialize<'de> for InsertSelect {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        ReturningFieldsRepr::deserialize(NumericKeys::new(deserializer)).map(Self::from)
    }
}

// ============================================================================
// WRITE OPERATIONS
// ============================================================================

/// Insert operation - inserts new records into a table.
///
/// Conflict handling: when `on_conflict` is `Some(InsertConflict)` with
/// `ConflictAction::Select`, an insert becomes an atomic get-or-create — a
/// row whose target columns match an existing row (via the named unique
/// index) is returned instead of inserted (nothing is written); otherwise the
/// record is inserted as usual. In implicit (non-interactive) batches a
/// commit-time unique violation on the target index is retried; explicit
/// transactions never retry and surface `unique_violation` as today.
#[derive(Debug, Clone, PartialEq)]
pub struct InsertOp {
    /// Target table (optionally qualified with repo).
    pub insert_into: TableRef,

    /// Each element is exactly one record's id-keyed storage MessagePack BIN.
    pub records_idmsgpack: Vec<ByteBuf>,

    /// Optional projection over the returned inserted records.
    ///
    /// Backward-compatible: when `None` (the default), inserted records
    /// come back unchanged. When `Some(InsertSelect { fields: Some(names) }),
    /// each returned row is restricted to the named fields.
    pub select: Option<InsertSelect>,

    /// Optional conflict handling (atomic get-or-create). Backward-
    /// compatible: absent (`None`) on the wire by default, and the old
    /// serialized bytes are unchanged. See [`InsertConflict`].
    pub on_conflict: Option<InsertConflict>,
}

/// Strictly deserializes one MessagePack BIN containing exactly one storage
/// value. Unlike `ByteBuf`'s general visitor, this rejects sequence and string
/// forms before validating the untrusted raw bytes without decoding them.
struct InsertRecord(ByteBuf);

impl<'de> Deserialize<'de> for InsertRecord {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct RecordVisitor;
        impl<'de> Visitor<'de> for RecordVisitor {
            type Value = InsertRecord;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a BIN containing one storage MessagePack value")
            }

            fn visit_bytes<E: serde::de::Error>(self, value: &[u8]) -> Result<Self::Value, E> {
                Self::visit_byte_buf(self, value.to_vec())
            }

            fn visit_byte_buf<E: serde::de::Error>(self, value: Vec<u8>) -> Result<Self::Value, E> {
                validate_insert_record(&value).map_err(E::custom)?;
                Ok(InsertRecord(ByteBuf::from(value)))
            }
        }
        deserializer.deserialize_byte_buf(RecordVisitor)
    }
}

// ============================================================================
// INSERT RECORD TEMPLATES (wire §8–§9)
// ============================================================================
//
// A record BIN that passes the storage walker stays a literal row (byte-
// compatible with the storage codec, including raw unsigned scalars beyond
// `i64::MAX`, which are never decoded). Any other record is admitted only as
// an executable-write template: its bytes must form one complete MessagePack
// value whose maps use canonical shortest-width BIN field ids without
// duplicates, and whose only permitted extension is the write-operand EXT
// tag +1 carrying exactly one strict numeric executable `FilterValue` that
// satisfies the same top-level/nested-context rule as `DVal`'s write
// operand. Extension tag +2, unknown tags and malformed payloads are
// refused. Error strings are static — no untrusted bytes are ever echoed.

/// Executable-write operand extension tag (wire §9); the only EXT admitted
/// inside an INSERT record BIN.
const INSERT_OPERAND_EXTENSION_TAG: i8 = 1;

/// Bounded depth for recursive walks over the decoded template AST and its
/// operand payloads. The strict template raw walker
/// (`walk_template_storage_value`) runs first and
/// already rejects nesting past the raw wire depth; this counter additionally
/// bounds every recursive tree walk in this module.
const INSERT_TEMPLATE_MAX_WALK_DEPTH: usize = 64;

const INSERT_TEMPLATE_TOO_DEEP: &str =
    "insert record nesting exceeds template decode depth, nesting limit 64";
const INSERT_RECORD_TOO_DEEP: &str =
    "insert record nesting exceeds the raw depth bound, nesting limit 256";

/// Which bound the raw template walk hit: the record's physical depth, or
/// the depth of the template (record and operand).
fn template_walk_refusal(record: &[u8], error: RawCursorError) -> &'static str {
    match error {
        RawCursorError::DepthExceeded
            if walk_raw_body(record) == Err(RawCursorError::DepthExceeded) =>
        {
            INSERT_RECORD_TOO_DEEP
        }
        RawCursorError::DepthExceeded => INSERT_TEMPLATE_TOO_DEEP,
        _ => "malformed messagepack insert record",
    }
}

/// Validates one INSERT record BIN for both decode and encode.
///
/// Storage-compatible literal records take the fast path unchanged. Records
/// containing an extension marker fail the storage walker and are then
/// admitted only under the strict template rules.
fn validate_insert_record(record: &[u8]) -> Result<(), &'static str> {
    if crate::wire::preflight::raw_cursor::walk_storage_value(record).is_ok() {
        return Ok(());
    }
    insert_record_template_operands(record).map(|_| ())
}

/// Extracts every legal EXT +1 write operand from one INSERT record BIN.
///
/// This is the planner's dependency source (wire §9): the referenced slots
/// inside template operands must become graph edges before execution. The
/// record is re-validated from scratch on every call and fails closed with a
/// static error on any malformed template — the caller must treat that as a
/// planning failure, never stage or execute the bytes.
pub(crate) fn insert_record_template_operands(
    record: &[u8],
) -> Result<Vec<FilterValue>, &'static str> {
    // Literal fast path: a storage-compatible record carries no extension
    // markers, so it can hold no template operand and no AST is built.
    if crate::wire::preflight::raw_cursor::walk_storage_value(record).is_ok() {
        return Ok(Vec::new());
    }
    // Mandatory strict-template physical bound (depth, declared lengths,
    // trailing bytes, malformed markers, canonical BIN field ids) BEFORE any
    // decoding or AST allocation.
    crate::wire::preflight::raw_cursor::walk_template_storage_value(record)
        .map_err(|error| template_walk_refusal(record, error))?;
    // `walk_template_storage_value` guarantees exactly one complete value and no trailing
    // bytes, so a single `read_value` consumes the whole frame.
    let mut cursor = std::io::Cursor::new(record);
    let value =
        rmpv::decode::read_value(&mut cursor).map_err(|_| "malformed messagepack insert record")?;
    // The raw walker retains raw unsigned scalars (`Value::Integer` holds
    // u64), so template records with values beyond `i64::MAX` are validated
    // here without ever being narrowed into a signed representation.
    let mut operands = Vec::new();
    template_walk(&value, 0, &mut operands)?;
    Ok(operands)
}

/// Recursively validates one template AST node, collecting EXT +1 operands.
///
/// Depth is bounded by an explicit counter ([`INSERT_TEMPLATE_MAX_WALK_DEPTH`]);
/// the raw walker has already bounded the physical nesting.
fn template_walk(
    value: &RmpvValue,
    depth: usize,
    operands: &mut Vec<FilterValue>,
) -> Result<(), &'static str> {
    if depth > INSERT_TEMPLATE_MAX_WALK_DEPTH {
        return Err(INSERT_TEMPLATE_TOO_DEEP);
    }
    match value {
        RmpvValue::Nil
        | RmpvValue::Boolean(_)
        | RmpvValue::Integer(_)
        | RmpvValue::F32(_)
        | RmpvValue::F64(_)
        | RmpvValue::String(_)
        | RmpvValue::Binary(_) => Ok(()),
        RmpvValue::Array(items) => {
            for item in items {
                template_walk(item, depth + 1, operands)?;
            }
            Ok(())
        }
        RmpvValue::Map(entries) => {
            let mut seen: BTreeSet<u64> = BTreeSet::new();
            for (key, child) in entries {
                let field_id = template_map_key(key)?;
                if !seen.insert(field_id) {
                    return Err("duplicate insert record field id");
                }
                template_walk(child, depth + 1, operands)?;
            }
            Ok(())
        }
        RmpvValue::Ext(tag, payload) => {
            if *tag != INSERT_OPERAND_EXTENSION_TAG {
                return Err("unexpected extension tag in insert record");
            }
            // The EXT payload is opaque to the outer record walk, so its
            // physical shape (depth, lengths, completeness) is independently
            // bounded before typed decoding; otherwise a nested +1 operand
            // could bypass the raw depth bound.
            crate::wire::preflight::raw_cursor::walk_raw_body(payload)
                .map_err(|_| "malformed insert record operand payload")?;
            let operand: FilterValue = crate::wire::codec::wire_decode(payload)
                .map_err(|_| "malformed insert record operand payload")?;
            if !valid_template_top_level_operand(&operand) {
                return Err("operand node is not valid in this insert-record context");
            }
            operands.push(operand);
            Ok(())
        }
    }
}

/// Decodes one canonical shortest-width little-endian nonzero BIN field id
/// (the same rule the storage walker enforces for record map keys).
fn template_map_key(key: &RmpvValue) -> Result<u64, &'static str> {
    let bytes = match key {
        RmpvValue::Binary(bytes) => bytes.as_slice(),
        _ => return Err("insert record map key is not a BIN field id"),
    };
    let decoded = match bytes {
        [low] => Ok(u64::from(*low)),
        [low, high] => Ok(u64::from(u16::from_le_bytes([*low, *high]))),
        [a, b, c, d] => Ok(u64::from(u32::from_le_bytes([*a, *b, *c, *d]))),
        [a, b, c, d, e, f, g, h] => Ok(u64::from_le_bytes([*a, *b, *c, *d, *e, *f, *g, *h])),
        _ => Err("insert record map key has invalid field id width"),
    }?;
    let canonical = match bytes.len() {
        1 => decoded != 0,
        2 => decoded > u64::from(u8::MAX),
        4 => decoded > u64::from(u16::MAX),
        _ => decoded > u64::from(u32::MAX),
    };
    if canonical {
        Ok(decoded)
    } else {
        Err("insert record map key is not canonically encoded")
    }
}

/// Bounded re-derivation of the write-operand context rule (`valid_write_
/// operand` in `write/operand.rs`, which is module-private): a `$ref` field
/// reference is only admitted nested inside a `$fn` argument list; every
/// other admitted node shape recurses with `allow_ref` reset to `false`.
fn valid_template_operand(value: &FilterValue, allow_ref: bool, depth: usize) -> bool {
    if depth > INSERT_TEMPLATE_MAX_WALK_DEPTH {
        return false;
    }
    match value {
        FilterValue::FieldRef { .. } => allow_ref,
        FilterValue::FnCall { call } => call
            .args()
            .iter()
            .all(|arg| valid_template_operand(arg, true, depth + 1)),
        FilterValue::Array(values) => values
            .iter()
            .all(|value| valid_template_operand(value, false, depth + 1)),
        FilterValue::Expr { expr } => expr
            .args
            .iter()
            .all(|value| valid_template_operand(value, false, depth + 1)),
        FilterValue::Cond { cond } => {
            valid_template_operand(&cond.then, false, depth + 1)
                && valid_template_operand(&cond.or_else, false, depth + 1)
        }
        FilterValue::Null
        | FilterValue::Bool(_)
        | FilterValue::Int(_)
        | FilterValue::Float(_)
        | FilterValue::Binary(_)
        | FilterValue::String(_)
        | FilterValue::QueryRef { .. }
        | FilterValue::Param { .. }
        // The event of a subscription delivery; refused outside one.
        | FilterValue::Reactive { .. }
        | FilterValue::LiteralKey { .. }
        | FilterValue::Navigation { .. }
        | FilterValue::LiteralDocument { .. } => true,
    }
}

/// Top-level EXT +1 payload rule (`valid_top_level_operand` in
/// `write/operand.rs`): the payload must be exactly one numeric executable
/// node (`$query`/`$fn`/`$expr`/`$cond`/binding param), not a bare literal
/// masquerading as an executable node, and must satisfy the nested-context
/// rule above.
fn valid_template_top_level_operand(value: &FilterValue) -> bool {
    matches!(
        value,
        FilterValue::QueryRef { .. }
            | FilterValue::FnCall { .. }
            | FilterValue::Expr { .. }
            | FilterValue::Cond { .. }
            | FilterValue::Param { .. }
            | FilterValue::Reactive { .. }
    ) && valid_template_operand(value, false, 0)
}

struct IndexedInsertValue<'a, T>(&'a T);

/// Serializes a DVal through the write-slot rules (no reflective keys).
struct WriteDValField<'a>(&'a crate::write::DVal);

impl Serialize for WriteDValField<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serialize_write_dval(self.0, serializer)
    }
}

impl<T: Serialize> Serialize for IndexedInsertValue<'_, T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        crate::wire::codec::serialize_indexed(self.0, serializer)
    }
}

impl Serialize for InsertOp {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        for record in &self.records_idmsgpack {
            validate_insert_record(record).map_err(serde::ser::Error::custom)?;
        }
        let mut member_count = 1;
        if !self.records_idmsgpack.is_empty() {
            member_count += 1;
        }
        if self.select.is_some() {
            member_count += 1;
        }
        if self.on_conflict.is_some() {
            member_count += 1;
        }
        let mut map = serializer.serialize_map(Some(member_count))?;
        map.serialize_entry(&0u64, &IndexedInsertValue(&self.insert_into))?;
        if !self.records_idmsgpack.is_empty() {
            map.serialize_entry(&2u64, &self.records_idmsgpack)?;
        }
        if let Some(select) = &self.select {
            map.serialize_entry(&3u64, &IndexedInsertValue(select))?;
        }
        if let Some(on_conflict) = &self.on_conflict {
            map.serialize_entry(&4u64, &IndexedInsertValue(on_conflict))?;
        }
        map.end()
    }
}

struct InsertOpKey(u64);

impl<'de> Deserialize<'de> for InsertOpKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct KeyVisitor;
        impl<'de> Visitor<'de> for KeyVisitor {
            type Value = InsertOpKey;
            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an unsigned InsertOp member id")
            }
            fn visit_u8<E: serde::de::Error>(self, value: u8) -> Result<Self::Value, E> {
                Ok(InsertOpKey(u64::from(value)))
            }
            fn visit_u16<E: serde::de::Error>(self, value: u16) -> Result<Self::Value, E> {
                Ok(InsertOpKey(u64::from(value)))
            }
            fn visit_u32<E: serde::de::Error>(self, value: u32) -> Result<Self::Value, E> {
                Ok(InsertOpKey(u64::from(value)))
            }
            fn visit_u64<E: serde::de::Error>(self, value: u64) -> Result<Self::Value, E> {
                Ok(InsertOpKey(value))
            }
            fn visit_u128<E: serde::de::Error>(self, value: u128) -> Result<Self::Value, E> {
                u64::try_from(value)
                    .map(InsertOpKey)
                    .map_err(|_| E::custom("invalid InsertOp member id"))
            }
            fn visit_i8<E: serde::de::Error>(self, _: i8) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_i16<E: serde::de::Error>(self, _: i16) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_i32<E: serde::de::Error>(self, _: i32) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_i128<E: serde::de::Error>(self, _: i128) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_borrowed_str<E: serde::de::Error>(
                self,
                _: &'de str,
            ) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_string<E: serde::de::Error>(self, _: String) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_bytes<E: serde::de::Error>(self, _: &[u8]) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_borrowed_bytes<E: serde::de::Error>(
                self,
                _: &'de [u8],
            ) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_byte_buf<E: serde::de::Error>(self, _: Vec<u8>) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
        }
        deserializer.deserialize_identifier(KeyVisitor)
    }
}

impl<'de> Deserialize<'de> for InsertOp {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct InsertOpVisitor;
        impl<'de> Visitor<'de> for InsertOpVisitor {
            type Value = InsertOp;
            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a numeric-key InsertOp map")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let (mut insert_into, mut records_idmsgpack, mut select, mut on_conflict) =
                    (None, None, None, None);
                while let Some(InsertOpKey(key)) = map.next_key()? {
                    match key {
                        0 if insert_into.is_none() => insert_into = Some(map.next_value()?),
                        1 => return Err(A::Error::custom("InsertOp member 1 is tombstoned")),
                        2 if records_idmsgpack.is_none() => {
                            let records: Vec<InsertRecord> = map.next_value()?;
                            records_idmsgpack =
                                Some(records.into_iter().map(|record| record.0).collect());
                        }
                        3 if select.is_none() => select = Some(map.next_value()?),
                        4 if on_conflict.is_none() => on_conflict = Some(map.next_value()?),
                        0..=4 => return Err(A::Error::custom("duplicate InsertOp member")),
                        _ => return Err(A::Error::custom("unknown InsertOp member")),
                    }
                }
                Ok(InsertOp {
                    insert_into: insert_into
                        .ok_or_else(|| A::Error::custom("missing InsertOp member 0"))?,
                    records_idmsgpack: records_idmsgpack.unwrap_or_default(),
                    select: select.flatten(),
                    on_conflict: on_conflict.flatten(),
                })
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                _: A,
            ) -> Result<Self::Value, A::Error> {
                Err(A::Error::custom(
                    "positional InsertOp form is not supported",
                ))
            }
        }
        NumericKeys::new(deserializer).deserialize_map(InsertOpVisitor)
    }
}

/// Update operation - updates records matching a filter.
#[derive(Debug, Clone, PartialEq)]
pub struct UpdateOp {
    /// Target table (optionally qualified with repo).
    pub update: TableRef,

    /// Filter condition (all records if omitted).
    pub where_clause: Option<Filter>,

    pub set: crate::write::DVal,

    /// Optional select configuration for returning updated records.
    pub select: Option<UpdateSelect>,

    /// Optimistic concurrency control: when `Some(v)`, every row this
    /// operation would match must currently be at version `v` — if ANY
    /// matched row's committed version differs, the ENTIRE operation is
    /// rejected with a `version_conflict` error and NO row is modified (no
    /// partial application). `None` (default) disables the check — existing
    /// callers are unaffected.
    ///
    /// The version is the same `MvccStore::version_of` value surfaced by
    /// `QueryResult::versions` when `ReadQuery::with_version == true`.
    /// Combined with the existing SSI read-set contour (the executor
    /// registers each matched key as a tx read at `expected_version`), this
    /// closes the race window between the check and commit.
    pub expected_version: Option<u64>,
}

#[derive(serde::Deserialize)]
#[serde(rename = "UpdateOp", deny_unknown_fields)]
struct UpdateOpRepr {
    update: TableRef,
    #[serde(default, rename = "where")]
    where_clause: Option<Filter>,
    #[serde(deserialize_with = "deserialize_write_dval")]
    set: crate::write::DVal,
    #[serde(default)]
    select: Option<UpdateSelect>,
    #[serde(default)]
    expected_version: Option<u64>,
}

impl<'de> Deserialize<'de> for UpdateOp {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        UpdateOpRepr::deserialize(NumericKeys::new(deserializer)).map(|repr| UpdateOp {
            update: repr.update,
            where_clause: repr.where_clause,
            set: repr.set,
            select: repr.select,
            expected_version: repr.expected_version,
        })
    }
}

impl Serialize for UpdateOp {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let member_count = 2
            + usize::from(self.where_clause.is_some())
            + usize::from(self.select.is_some())
            + usize::from(self.expected_version.is_some());
        let mut map = serializer.serialize_map(Some(member_count))?;
        map.serialize_entry(&0u64, &self.update)?;
        if let Some(where_clause) = &self.where_clause {
            map.serialize_entry(&1u64, where_clause)?;
        }
        map.serialize_entry(&2u64, &WriteDValField(&self.set))?;
        if let Some(select) = &self.select {
            map.serialize_entry(&3u64, select)?;
        }
        if let Some(expected_version) = &self.expected_version {
            map.serialize_entry(&4u64, expected_version)?;
        }
        map.end()
    }
}

/// Set operation - upsert by key (update if exists, insert if not).
///
/// Upsert has no `on_conflict` option: its semantics are already
/// "on conflict do update". Unlike [`InsertOp`] with
/// `ConflictAction::Select`, a concurrent commit-time unique violation on
/// the upsert key inside an implicit batch is retried (re-run merges into
/// the committed row); explicit transactions surface `unique_violation`.
#[derive(Debug, Clone, PartialEq)]
pub struct SetOp {
    /// Target table (optionally qualified with repo).
    pub set: TableRef,

    /// Key to match (id or unique field, format-agnostic).
    pub key: crate::write::DVal,

    /// Value to set (merged with existing on update, format-agnostic).
    pub value: crate::write::DVal,
}

#[derive(serde::Deserialize)]
#[serde(rename = "SetOp", deny_unknown_fields)]
struct SetOpRepr {
    set: TableRef,
    #[serde(deserialize_with = "deserialize_write_dval")]
    key: crate::write::DVal,
    #[serde(deserialize_with = "deserialize_write_dval")]
    value: crate::write::DVal,
}

impl<'de> Deserialize<'de> for SetOp {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        SetOpRepr::deserialize(NumericKeys::new(deserializer)).map(|repr| SetOp {
            set: repr.set,
            key: repr.key,
            value: repr.value,
        })
    }
}

impl Serialize for SetOp {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(3))?;
        map.serialize_entry(&0u64, &self.set)?;
        map.serialize_entry(&1u64, &WriteDValField(&self.key))?;
        map.serialize_entry(&2u64, &WriteDValField(&self.value))?;
        map.end()
    }
}

/// Delete operation - deletes records matching a filter.
#[derive(Debug, Clone, PartialEq)]
pub struct DeleteOp {
    /// Target table (optionally qualified with repo).
    pub delete_from: TableRef,

    /// Filter condition (required for safety).
    pub where_clause: Filter,

    /// Optional RETURNING configuration. When `None`, no rows are returned
    /// (only `affected`). When `Some`, the matched-and-deleted rows are
    /// returned, optionally restricted to a field projection.
    pub select: Option<DeleteSelect>,

    /// Optimistic concurrency control — see [`UpdateOp::expected_version`].
    /// Same semantics: when `Some(v)`, every matched row must currently be
    /// at version `v` or the whole delete aborts with `version_conflict`
    /// and no row is removed.
    pub expected_version: Option<u64>,
}

#[derive(serde::Deserialize)]
#[serde(rename = "DeleteOp", deny_unknown_fields)]
struct DeleteOpRepr {
    delete_from: TableRef,
    #[serde(rename = "where")]
    where_clause: Filter,
    #[serde(default)]
    select: Option<DeleteSelect>,
    #[serde(default)]
    expected_version: Option<u64>,
}

impl<'de> Deserialize<'de> for DeleteOp {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        DeleteOpRepr::deserialize(NumericKeys::new(deserializer)).map(|repr| DeleteOp {
            delete_from: repr.delete_from,
            where_clause: repr.where_clause,
            select: repr.select,
            expected_version: repr.expected_version,
        })
    }
}

impl Serialize for DeleteOp {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let member_count =
            2 + usize::from(self.select.is_some()) + usize::from(self.expected_version.is_some());
        let mut map = serializer.serialize_map(Some(member_count))?;
        map.serialize_entry(&0u64, &self.delete_from)?;
        map.serialize_entry(&1u64, &self.where_clause)?;
        if let Some(select) = &self.select {
            map.serialize_entry(&2u64, select)?;
        }
        if let Some(expected_version) = &self.expected_version {
            map.serialize_entry(&3u64, expected_version)?;
        }
        map.end()
    }
}
