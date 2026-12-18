//! Raw MessagePack value visitor for `QueryResultValue::Unresolved` payloads.

use serde::de::{Deserializer, Error as DeError, MapAccess, Visitor};

/// Raw recursive deserializer for `QueryResultValue::Unresolved` payloads.
///
/// Unlike buffering into `rmpv::Value` first and validating afterwards, this
/// visitor observes every map key directly from serde callbacks BEFORE any
/// `rmpv::Value` is built, so signed-integer key markers (`visit_i8` /
/// `visit_i16` / `visit_i32` / `visit_i64` / `visit_i128`) are rejected at the
/// exact point the MessagePack marker is observed. No raw bytes are retained:
/// values are converted to `rmpv::Value` eagerly as callbacks arrive, and
/// marker provenance for already-converted positive integers is NOT preserved.
/// This is why the previous buffer-then-validate helper could not prove key
/// provenance and was removed.
///
/// Key mode (`in_key == true`) propagates through the entire key subtree,
/// which strictly rejects signed integers anywhere inside a (possibly
/// nested) map/array key — stricter than rmpv's permissive key handling but
/// intentionally so for the DVal/sub-batch key contract (unsigned slots and
/// BIN keys). Value positions keep rmpv semantics: signed-positive scalar
/// markers are legal `Int` data (§A: existing scalar-value rules do not
/// change).
///
/// One narrow laundering vector remains and is closed contextually: any
/// signed integer (even positive) would be re-encoded canonically by
/// `QueryResultValue::resolve` via `write_uint`/`write_sint`, silently
/// flipping a signed marker to unsigned before the strict receipt decoders
/// run. Direct scalar values occupying typed-receipt identifier members —
/// member 0 of a numeric-key-18 schema-receipt payload (op tag, design §12)
/// or member 0 of a numeric-key-13 LIST INDEXES payload (target) — therefore
/// carry [`ValueContext::StrictUnsignedIdentifier`], which refuses signed
/// markers at observation. The context is armed ONLY in generic (value
/// position) maps, only one level deep, and a container in the member-0
/// position downgrades back to `Generic` — so a sub-batch slot 18 holding a
/// whole child `QueryResult` (whose member 0 is a `TransactionInfo` map with
/// a legal signed scalar `tx_id`) is unaffected.
///
/// A second, deeper laundering vector is closed the same narrow way: a
/// SchemaReceipt **GET** (op tag 55, design §12) body is
/// `{0: 55, 1: SchemaGetReceipt}`, and `SchemaGetReceipt` member 2 is
/// `Vec<FieldRuleDto>`; each `FieldRuleWire` record's member 0 is
/// `path: IdPath` — an array of `FieldId`. A signed-positive integer there
/// would be re-encoded unsigned by `resolve` and silently accepted by the
/// strict `FieldId` decoder. When a payload map under key 18 proves member 0
/// == 55, the chain payload member 1 → Get payload member 2 → each rule
/// record's member 0 is marked: direct scalars in that position refuse
/// signed markers, and an `IdPath` ARRAY marks its elements as strict
/// unsigned identifiers. The chain is depth- and container-limited (only
/// valid numeric-key-18 GET receipt payloads arm it), non-55 op tags and
/// unrelated members stay generic, and legitimate signed scalar data
/// elsewhere is untouched. The same narrow marking extends to the
/// path-bearing members of the rule records (numeric ids confirmed in
/// `admin/types/db/schema_ops.rs`): member 16 `compare: {0: other IdPath,
/// 1: op}` marks member 0, and member 17 `foreign_key: {0: ref_table,
/// 1: ref_field IdPath, ...}` marks member 1; a `FieldRuleWire` member 0
/// path, a compare `other` path, and an FK `ref_field` path all refuse
/// signed markers as direct scalars and mark their array elements as
/// strict unsigned identifiers. DESCRIBE TABLE (record tag 25) carries the
/// same `Vec<FieldRuleDto>` schema at member 2 of its payload, so a
/// numeric-key-25 record map in a generic value position arms a
/// `DescribeReceiptPayload` context whose member 2 enters the same rule
/// chain — never a blanket rule on ordinary values. The tag-13 LIST
/// INDEXES payload's member 0 (target) is a strict unsigned identifier
/// (`UnsignedU8` at the typed layer). LIST INDEXES payloads carry no field
/// paths (`SchemaIndexEntry` is name/unique/kind only), and schema
/// mutations carry none either, so no other receipt shape needs marking.
pub(super) struct RawQueryResultValueVisitor {
    /// `true` while deserializing a map-key subtree: signed integer
    /// callbacks are rejected before conversion.
    in_key: bool,
    /// Contextual strictness for the value being deserialized.
    context: ValueContext,
}

/// Contextual marker strictness carried through [`RawValueSeed`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ValueContext {
    /// Ordinary query-result data: rmpv scalar semantics, signed markers
    /// allowed in value positions.
    Generic,
    /// Value under numeric key 18 in a generic map: a one-level
    /// schema-receipt payload map whose member 0 is the op tag.
    SchemaReceiptPayload,
    /// Value under numeric key 13 in a generic map: a one-level
    /// LIST INDEXES payload map whose member 0 is the target.
    ListIndexesPayload,
    /// Value under numeric key 25 in a generic map: a one-level DESCRIBE
    /// TABLE payload map whose member 2 is the `Vec<FieldRuleDto>` schema.
    DescribeReceiptPayload,
    /// Direct scalar in a typed-receipt identifier member (payload member
    /// 0): signed markers refused. Containers downgrade back to
    /// [`ValueContext::Generic`] — the strictness applies only to that
    /// direct scalar and never leaks through nested containers.
    StrictUnsignedIdentifier,
    /// Value under payload member 1 of a proven op-tag-55 GET receipt: the
    /// typed `SchemaGetReceipt` payload map.
    SchemaGetPayload,
    /// Value under `SchemaGetReceipt` member 2: the `Vec<FieldRuleDto>`
    /// array; its sequence elements are `FieldRuleWire` records.
    SchemaGetSchemaArray,
    /// One `FieldRuleWire` record map inside a GET/DESCRIBE schema array.
    SchemaGetRuleRecord,
    /// Value under a rule record's member 0 (`path: IdPath`) or member 16
    /// compare `other` path, or an FK payload's member 1 (`ref_field:
    /// IdPath`): direct scalars refuse signed markers; arrays mark each
    /// element as [`ValueContext::StrictUnsignedIdentifier`]; other
    /// containers downgrade to [`ValueContext::Generic`].
    SchemaGetFieldPath,
    /// Value under a rule record's member 16 (`compare: {0: other, 1: op}`).
    SchemaGetCompareMap,
    /// Value under a rule record's member 17
    /// (`foreign_key: {0: ref_table, 1: ref_field, ...}`).
    SchemaGetFkPayload,
}

impl RawQueryResultValueVisitor {
    pub(super) fn value_visitor() -> Self {
        Self {
            in_key: false,
            context: ValueContext::Generic,
        }
    }

    fn reject_signed_marker<E: DeError>(&self) -> Result<(), E> {
        if self.in_key {
            return Err(E::custom(
                "map keys must use unsigned integer MessagePack markers",
            ));
        }
        if matches!(
            self.context,
            ValueContext::StrictUnsignedIdentifier | ValueContext::SchemaGetFieldPath
        ) {
            return Err(E::custom(
                "typed receipt identifiers must use unsigned MessagePack integer markers",
            ));
        }
        Ok(())
    }

    /// Value context for a map entry of the current map, per its key.
    ///
    /// Explicit state machine: generic maps arm one-level typed-receipt
    /// payload contexts on keys 18/13; those payload maps put member 0 into
    /// the strict-identifier context; a proven op-tag-55 GET payload arms
    /// the narrow `SchemaGet*` chain (payload member 1 → Get member 2 →
    /// rule record member 0); strict-identifier members never arm anything
    /// (and their containers downgrade to generic in `visit_map`).
    fn entry_value_context(&self, key: &rmpv::Value, get_armed: bool) -> ValueContext {
        if self.in_key {
            return ValueContext::Generic;
        }
        match self.context {
            ValueContext::Generic => match key.as_u64() {
                Some(18) => ValueContext::SchemaReceiptPayload,
                Some(13) => ValueContext::ListIndexesPayload,
                Some(25) => ValueContext::DescribeReceiptPayload,
                _ => ValueContext::Generic,
            },
            ValueContext::ListIndexesPayload => match key.as_u64() {
                Some(0) => ValueContext::StrictUnsignedIdentifier,
                _ => ValueContext::Generic,
            },
            ValueContext::DescribeReceiptPayload => match key.as_u64() {
                Some(2) => ValueContext::SchemaGetSchemaArray,
                _ => ValueContext::Generic,
            },
            ValueContext::SchemaReceiptPayload => match key.as_u64() {
                Some(0) => ValueContext::StrictUnsignedIdentifier,
                Some(1) if get_armed => ValueContext::SchemaGetPayload,
                _ => ValueContext::Generic,
            },
            ValueContext::SchemaGetPayload => match key.as_u64() {
                Some(2) => ValueContext::SchemaGetSchemaArray,
                _ => ValueContext::Generic,
            },
            ValueContext::SchemaGetRuleRecord => match key.as_u64() {
                Some(0) => ValueContext::SchemaGetFieldPath,
                Some(16) => ValueContext::SchemaGetCompareMap,
                Some(17) => ValueContext::SchemaGetFkPayload,
                _ => ValueContext::Generic,
            },
            ValueContext::SchemaGetCompareMap => match key.as_u64() {
                Some(0) => ValueContext::SchemaGetFieldPath,
                _ => ValueContext::Generic,
            },
            ValueContext::SchemaGetFkPayload => match key.as_u64() {
                Some(1) => ValueContext::SchemaGetFieldPath,
                _ => ValueContext::Generic,
            },
            _ => ValueContext::Generic,
        }
    }

    /// Context for sequence elements of the current value.
    ///
    /// Context never leaks through containers EXCEPT where the design
    /// demands it: the GET-receipt schema array marks its rule records, and
    /// an `IdPath` array marks its `FieldId` elements as strict unsigned.
    fn element_context(&self) -> ValueContext {
        if self.in_key {
            return ValueContext::Generic;
        }
        match self.context {
            ValueContext::SchemaGetSchemaArray => ValueContext::SchemaGetRuleRecord,
            ValueContext::SchemaGetFieldPath => ValueContext::StrictUnsignedIdentifier,
            _ => ValueContext::Generic,
        }
    }
}

impl<'de> Visitor<'de> for RawQueryResultValueVisitor {
    type Value = rmpv::Value;

    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.in_key {
            formatter.write_str("an unsigned integer, string or BIN map key")
        } else {
            formatter.write_str("any valid MessagePack query result value")
        }
    }

    fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_any(Self {
            in_key: self.in_key,
            context: self.context,
        })
    }

    fn visit_none<E: DeError>(self) -> Result<Self::Value, E> {
        Ok(rmpv::Value::Nil)
    }

    fn visit_unit<E: DeError>(self) -> Result<Self::Value, E> {
        Ok(rmpv::Value::Nil)
    }

    fn visit_bool<E: DeError>(self, value: bool) -> Result<Self::Value, E> {
        Ok(rmpv::Value::Boolean(value))
    }

    // Unsigned-integer callbacks prove an unsigned MessagePack marker:
    // rmp-serde 1.3.1 `any_num` (src/decode.rs) maps `FixPos`/`U8` to
    // `visit_u8`, `U16`/`U32`/`U64` to the matching `visit_u*`, and
    // `FixNeg`/`I8`-`I64` to `visit_i8`-`visit_i64`. All typed entry points
    // (`deserialize_u64` etc.) are `forward_to_deserialize_any!`, so they
    // route through the same marker-driven mapping and can never surface a
    // signed marker via `visit_u*`. `RawValueSeed` always calls
    // `deserialize_any`, so keys carry exact marker evidence and only the
    // `visit_i*` guards below are needed.
    fn visit_u8<E: DeError>(self, value: u8) -> Result<Self::Value, E> {
        Ok(rmpv::Value::from(u64::from(value)))
    }

    fn visit_u16<E: DeError>(self, value: u16) -> Result<Self::Value, E> {
        Ok(rmpv::Value::from(u64::from(value)))
    }

    fn visit_u32<E: DeError>(self, value: u32) -> Result<Self::Value, E> {
        Ok(rmpv::Value::from(u64::from(value)))
    }

    fn visit_u64<E: DeError>(self, value: u64) -> Result<Self::Value, E> {
        Ok(rmpv::Value::from(value))
    }

    fn visit_i8<E: DeError>(self, value: i8) -> Result<Self::Value, E> {
        self.reject_signed_marker()?;
        Ok(rmpv::Value::from(value))
    }

    fn visit_i16<E: DeError>(self, value: i16) -> Result<Self::Value, E> {
        self.reject_signed_marker()?;
        Ok(rmpv::Value::from(value))
    }

    fn visit_i32<E: DeError>(self, value: i32) -> Result<Self::Value, E> {
        self.reject_signed_marker()?;
        Ok(rmpv::Value::from(value))
    }

    fn visit_i64<E: DeError>(self, value: i64) -> Result<Self::Value, E> {
        self.reject_signed_marker()?;
        Ok(rmpv::Value::from(value))
    }

    fn visit_i128<E: DeError>(self, value: i128) -> Result<Self::Value, E> {
        // Mirror rmpv, which only materialises i64 integers: wider signed
        // values are unsupported in value position too.
        let value =
            i64::try_from(value).map_err(|_| E::custom("signed integer out of i64 range"))?;
        self.reject_signed_marker()?;
        Ok(rmpv::Value::from(value))
    }

    fn visit_f32<E: DeError>(self, value: f32) -> Result<Self::Value, E> {
        Ok(rmpv::Value::F32(value))
    }

    fn visit_f64<E: DeError>(self, value: f64) -> Result<Self::Value, E> {
        Ok(rmpv::Value::F64(value))
    }

    fn visit_str<E: DeError>(self, value: &str) -> Result<Self::Value, E> {
        Ok(rmpv::Value::String(rmpv::Utf8String::from(value)))
    }

    fn visit_string<E: DeError>(self, value: String) -> Result<Self::Value, E> {
        Ok(rmpv::Value::String(rmpv::Utf8String::from(value)))
    }

    fn visit_bytes<E: DeError>(self, value: &[u8]) -> Result<Self::Value, E> {
        // BIN keys (e.g. DVal maps) and binary values.
        Ok(rmpv::Value::Binary(value.to_vec()))
    }

    fn visit_byte_buf<E: DeError>(self, value: Vec<u8>) -> Result<Self::Value, E> {
        Ok(rmpv::Value::Binary(value))
    }

    fn visit_seq<A: serde::de::SeqAccess<'de>>(
        self,
        mut access: A,
    ) -> Result<Self::Value, A::Error> {
        // Context never leaks through containers except the two marked
        // sequence positions (GET schema array elements, `IdPath` elements).
        let element_context = self.element_context();
        let mut items = Vec::new();
        while let Some(item) = access.next_element_seed(RawValueSeed {
            in_key: self.in_key,
            context: element_context,
        })? {
            items.push(item);
        }
        Ok(rmpv::Value::Array(items))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<Self::Value, A::Error> {
        // A container in a strict-identifier position is not the direct
        // typed-receipt scalar: downgrade to generic (no leak, no false
        // rejection of e.g. a sub-batch slot-18 child `QueryResult` whose
        // member 0 is a `TransactionInfo` map with legal signed scalars).
        if matches!(
            self.context,
            ValueContext::StrictUnsignedIdentifier | ValueContext::SchemaGetFieldPath
        ) {
            let mut entries = Vec::new();
            while let Some(key) = access.next_key_seed(RawValueSeed {
                in_key: true,
                context: ValueContext::Generic,
            })? {
                let value = access.next_value_seed(RawValueSeed {
                    in_key: false,
                    context: ValueContext::Generic,
                })?;
                entries.push((key, value));
            }
            return Ok(rmpv::Value::Map(entries));
        }
        let mut entries = Vec::new();
        // Narrow GET-receipt tracking: only after the payload map's member 0
        // proves op tag 55 does member 1 arm the `SchemaGet*` chain. Keys
        // out of order simply keep the chain disarmed (no false arming).
        let mut get_armed = false;
        while let Some(key) = access.next_key_seed(RawValueSeed {
            in_key: true,
            context: ValueContext::Generic,
        })? {
            let is_op_tag_member = self.context == ValueContext::SchemaReceiptPayload
                && key.as_u64() == Some(0)
                && !self.in_key;
            let value_context = self.entry_value_context(&key, get_armed);
            let value = access.next_value_seed(RawValueSeed {
                in_key: false,
                context: value_context,
            })?;
            if is_op_tag_member && value.as_u64() == Some(55) {
                get_armed = true;
            }
            entries.push((key, value));
        }
        Ok(rmpv::Value::Map(entries))
    }

    fn visit_newtype_struct<D: Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> Result<Self::Value, D::Error> {
        // MessagePack Ext arrives as a newtype struct wrapping a
        // (tag, binary) tuple; mirrors `rmpv::Value`'s own Deserialize.
        struct RawExtVisitor {
            in_key: bool,
        }

        impl<'de> Visitor<'de> for RawExtVisitor {
            type Value = rmpv::Value;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a valid MessagePack Ext")
            }

            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut access: A,
            ) -> Result<Self::Value, A::Error> {
                let tag = access
                    .next_element_seed(RawValueSeed {
                        in_key: self.in_key,
                        context: ValueContext::Generic,
                    })?
                    .ok_or_else(|| A::Error::invalid_length(0, &self))?;
                let bytes = access
                    .next_element::<serde_bytes::ByteBuf>()?
                    .ok_or_else(|| A::Error::invalid_length(1, &self))?;
                let tag = match tag {
                    rmpv::Value::Integer(integer) => integer
                        .as_i64()
                        .and_then(|tag| i8::try_from(tag).ok())
                        .ok_or_else(|| A::Error::custom("MessagePack Ext tag out of range"))?,
                    _ => return Err(A::Error::custom("MessagePack Ext tag must be an integer")),
                };
                Ok(rmpv::Value::Ext(tag, bytes.to_vec()))
            }
        }

        deserializer.deserialize_tuple(
            2,
            RawExtVisitor {
                in_key: self.in_key,
            },
        )
    }
}

/// `DeserializeSeed` wrapper so a single visitor type can be reused for map
/// keys (strict key mode), typed-receipt identifier scalars, and generic
/// values.
pub(super) struct RawValueSeed {
    in_key: bool,
    context: ValueContext,
}

impl<'de> serde::de::DeserializeSeed<'de> for RawValueSeed {
    type Value = rmpv::Value;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_any(RawQueryResultValueVisitor {
            in_key: self.in_key,
            context: self.context,
        })
    }
}
