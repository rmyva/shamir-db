//! [`BatchResponse`] — the wire DTO returned after executing a batch.
//!
//! Numeric members (field-id-wire §7/§14): `0` id, `1` results, `2`
//! execution_plan, `3` edge_provenance, `4` execution_time_us, `5`
//! transaction. Member `6` former `interner_delta` is tombstoned: never
//! emitted and refused on decode (no ambient interner names on ordinary
//! success, §B). The echoed id and every slot key decode strictly from
//! unsigned MessagePack integer markers only, and duplicate slots are
//! refused instead of collapsing last-wins.

use crate::read::{OpSlot, QueryResult};
use serde::de::{self, Deserializer, MapAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize, Serializer};
use shamir_collections::TMap;
use std::collections::BTreeSet;
use std::fmt;

use crate::batch::batch_limits::BatchLimits;
use crate::batch::edge_kind::EdgeKind;
use crate::batch::interner_delta::InternerDelta;
use crate::batch::transaction_info::TransactionInfo;

/// Batch response with results.
///
/// # Wire Format
///
/// ```text
/// {
///   0: id,
///   1: { op_slot: [...], ... },
///   2: [[1, 2], [3]],
///   3: { 3: { 1: edge_kind, ... } },
///   4: execution_time_us,
///   5: transaction?
/// }
/// ```
///
/// Member `6` is the tombstoned `interner_delta`; the local field below is
/// retained for API compatibility but is never emitted and refused on
/// decode.
///
/// `#[non_exhaustive]`: reply metadata grows (new plan/visibility fields),
/// so downstream code must construct via [`BatchResponse::default`] plus the
/// `with_*` builders instead of struct literals.
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct BatchResponse {
    /// Echoed request ID from BatchRequest.
    pub id: u64,

    /// Results by operation slot.
    pub results: TMap<OpSlot, QueryResult>,

    /// Execution plan (for debugging).
    ///
    /// Each inner array contains operation slots in the same stage.
    pub execution_plan: Vec<Vec<OpSlot>>,

    /// Dependency-edge provenance (for debugging): operation slot -> dependency slot ->
    /// whether the edge came from an explicit `after`, an auto-extracted
    /// query reference, or both. Lets the client tell ordering-only
    /// edges apart from real data-flow edges in `execution_plan`.
    pub edge_provenance: TMap<OpSlot, TMap<OpSlot, EdgeKind>>,

    /// Total execution time in microseconds.
    pub execution_time_us: u64,

    /// Transaction info (if transactional).
    pub transaction: Option<TransactionInfo>,

    /// Tombstoned (§B): former per-repo interner deltas. Kept as a local
    /// compatibility field only; never emitted on the wire and refused on
    /// decode.
    pub interner_delta: TMap<String, InternerDelta>,
}

impl BatchResponse {
    /// Sets `id` — the echoed request ID.
    pub fn with_id(mut self, id: u64) -> Self {
        self.id = id;
        self
    }
    /// Sets `results` — results by operation slot.
    pub fn with_results(mut self, results: TMap<OpSlot, QueryResult>) -> Self {
        self.results = results;
        self
    }
    /// Adds one slot's result, preserving insertion order.
    pub fn with_result(mut self, slot: OpSlot, result: QueryResult) -> Self {
        self.results.insert(slot, result);
        self
    }
    /// Sets `execution_plan` — stages of operation slots (for debugging).
    pub fn with_execution_plan(mut self, execution_plan: Vec<Vec<OpSlot>>) -> Self {
        self.execution_plan = execution_plan;
        self
    }
    /// Sets `edge_provenance` — dependency-edge provenance (for debugging).
    pub fn with_edge_provenance(
        mut self,
        edge_provenance: TMap<OpSlot, TMap<OpSlot, EdgeKind>>,
    ) -> Self {
        self.edge_provenance = edge_provenance;
        self
    }
    /// Sets `execution_time_us` — total execution time in microseconds.
    pub fn with_execution_time_us(mut self, execution_time_us: u64) -> Self {
        self.execution_time_us = execution_time_us;
        self
    }
    /// Sets `transaction` — transaction info (if transactional).
    pub fn with_transaction(mut self, transaction: Option<TransactionInfo>) -> Self {
        self.transaction = transaction;
        self
    }
    /// Sets `interner_delta` — tombstoned compatibility field; never emitted.
    pub fn with_interner_delta(mut self, interner_delta: TMap<String, InternerDelta>) -> Self {
        self.interner_delta = interner_delta;
        self
    }
}

impl Serialize for BatchResponse {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let optional_members =
            (!self.edge_provenance.is_empty()) as usize + self.transaction.is_some() as usize;
        let mut map = serializer.serialize_map(Some(4 + optional_members))?;
        map.serialize_entry(&0u64, &self.id)?;
        map.serialize_entry(&1u64, &self.results)?;
        map.serialize_entry(&2u64, &self.execution_plan)?;
        if !self.edge_provenance.is_empty() {
            map.serialize_entry(&3u64, &self.edge_provenance)?;
        }
        map.serialize_entry(&4u64, &self.execution_time_us)?;
        if let Some(transaction) = &self.transaction {
            map.serialize_entry(&5u64, transaction)?;
        }
        // Member 6 `interner_delta` is a tombstone: never emitted.
        map.end()
    }
}

impl<'de> Deserialize<'de> for BatchResponse {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(ResponseVisitor)
    }
}

/// One unsigned MessagePack integer marker decoded into a `u64`. Signed,
/// float, text, bool, nil, byte and sequence markers are refused — Serde's
/// default unsigned callbacks would otherwise accept non-negative signed
/// markers by coercion.
#[derive(Debug, Clone, Copy)]
struct StrictU64(u64);

impl<'de> Deserialize<'de> for StrictU64 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct UnsignedVisitor;

        impl<'de> Visitor<'de> for UnsignedVisitor {
            type Value = StrictU64;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an unsigned MessagePack integer")
            }

            fn visit_u8<E: de::Error>(self, v: u8) -> Result<Self::Value, E> {
                Ok(StrictU64(u64::from(v)))
            }

            fn visit_u16<E: de::Error>(self, v: u16) -> Result<Self::Value, E> {
                Ok(StrictU64(u64::from(v)))
            }

            fn visit_u32<E: de::Error>(self, v: u32) -> Result<Self::Value, E> {
                Ok(StrictU64(u64::from(v)))
            }

            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
                Ok(StrictU64(v))
            }

            fn visit_u128<E: de::Error>(self, v: u128) -> Result<Self::Value, E> {
                u64::try_from(v)
                    .map(StrictU64)
                    .map_err(|_| E::custom("integer out of the unsigned wire range"))
            }
        }

        deserializer.deserialize_any(UnsignedVisitor)
    }
}

/// One unsigned slot key decoded into an [`OpSlot`].
#[derive(Debug, Clone, Copy)]
struct StrictSlot(OpSlot);

impl<'de> Deserialize<'de> for StrictSlot {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        StrictU64::deserialize(deserializer).map(|StrictU64(slot)| StrictSlot(OpSlot(slot)))
    }
}

/// A slot-keyed map decoded with duplicate-slot refusal: the second
/// occurrence of a slot is an error before any value is returned, never a
/// last-wins collapse.
struct SlotMap<V>(TMap<OpSlot, V>);

impl<'de, V: Deserialize<'de>> Deserialize<'de> for SlotMap<V> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct SlotMapVisitor<V>(std::marker::PhantomData<V>);

        impl<'de, V: Deserialize<'de>> Visitor<'de> for SlotMapVisitor<V> {
            type Value = SlotMap<V>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a map of unsigned operation slots to results")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let cap = BatchLimits::CEILING.max_queries;
                // Preallocate from the size hint, clamped to the ceiling, so
                // an attacker-declared map length cannot force an oversized
                // allocation before any entry is decoded (§A.18).
                let mut slots = TMap::default();
                slots.reserve(map.size_hint().unwrap_or(0).min(cap));
                while slots.len() < cap {
                    let Some(StrictSlot(slot)) = map.next_key::<StrictSlot>()? else {
                        return Ok(SlotMap(slots));
                    };
                    if slots.contains_key(&slot) {
                        return Err(de::Error::custom(
                            "duplicate operation slot in BatchResponse",
                        ));
                    }
                    let value = map.next_value::<V>()?;
                    slots.insert(slot, value);
                }
                // Ceiling reached: refuse the key of entry cap+1 before its
                // value is decoded, so no untrusted bytes are materialized
                // for it.
                if map.next_key::<StrictSlot>()?.is_some() {
                    return Err(de::Error::invalid_length(
                        cap + 1,
                        &"no more than BatchLimits::CEILING.max_queries slots",
                    ));
                }
                Ok(SlotMap(slots))
            }
        }

        deserializer.deserialize_map(SlotMapVisitor(std::marker::PhantomData))
    }
}

struct ResponseVisitor;

impl<'de> Visitor<'de> for ResponseVisitor {
    type Value = BatchResponse;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a numeric-keyed BatchResponse map (ids 0..=5)")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut id: Option<u64> = None;
        let mut results: Option<TMap<OpSlot, QueryResult>> = None;
        let mut execution_plan: Option<Vec<Vec<OpSlot>>> = None;
        let mut edge_provenance: Option<TMap<OpSlot, TMap<OpSlot, EdgeKind>>> = None;
        let mut execution_time_us: Option<u64> = None;
        let mut transaction: Option<Option<TransactionInfo>> = None;
        let mut seen = BTreeSet::new();
        while let Some(StrictU64(member)) = map.next_key::<StrictU64>()? {
            if !seen.insert(member) {
                return Err(de::Error::custom("duplicate BatchResponse member"));
            }
            match member {
                0 => id = Some(map.next_value::<StrictU64>()?.0),
                1 => results = Some(map.next_value::<SlotMap<QueryResult>>()?.0),
                2 => {
                    execution_plan = Some(
                        map.next_value::<Vec<Vec<StrictSlot>>>()?
                            .into_iter()
                            .map(|stage| stage.into_iter().map(|StrictSlot(slot)| slot).collect())
                            .collect(),
                    )
                }
                3 => {
                    edge_provenance = Some(
                        map.next_value::<SlotMap<SlotMap<EdgeKind>>>()?
                            .0
                            .into_iter()
                            .map(|(k, SlotMap(inner))| (k, inner))
                            .collect(),
                    )
                }
                4 => execution_time_us = Some(map.next_value::<StrictU64>()?.0),
                5 => transaction = Some(map.next_value()?),
                // Tombstoned member: refused, never treated as unknown
                // extension or silently skipped.
                6 => {
                    return Err(de::Error::custom(
                        "BatchResponse member 6 (interner_delta) is tombstoned and is not accepted on the wire",
                    ));
                }
                n => {
                    // #2618: inside a success reply an unknown optional
                    // member is skipped with its whole value (the nesting
                    // budget still counts its containers); the tombstone
                    // above stays refused in both modes. A standalone
                    // (strict) decode keeps refusing, so the hostile-input
                    // contract on the bare type is unchanged.
                    if crate::wire::codec::strict_ids::tolerant_reply_scope() {
                        let _: de::IgnoredAny = map.next_value()?;
                    } else {
                        return Err(de::Error::custom(format!(
                            "unknown BatchResponse member {n}"
                        )));
                    }
                }
            }
        }
        Ok(BatchResponse::default()
            .with_id(id.ok_or_else(|| de::Error::missing_field("id"))?)
            .with_results(results.unwrap_or_default())
            .with_execution_plan(
                execution_plan.ok_or_else(|| de::Error::missing_field("execution_plan"))?,
            )
            .with_edge_provenance(edge_provenance.unwrap_or_default())
            .with_execution_time_us(
                execution_time_us.ok_or_else(|| de::Error::missing_field("execution_time_us"))?,
            )
            .with_transaction(transaction.flatten())
            .with_interner_delta(TMap::default()))
    }
}
