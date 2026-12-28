//! [`BatchRequest`] — the wire DTO for a batch of operations.

use crate::read::filter::filter_enum::numeric_serde::{NumericKeys, NumericValue};
use crate::read::{OpSlot, ScopeTable};
use serde::ser::{SerializeMap, SerializeSeq, SerializeTuple};
use serde::{Deserialize, Serialize, Serializer};
use shamir_collections::TMap;
use std::collections::BTreeSet;
use std::fmt;

use crate::batch::batch_limits::BatchLimits;
use crate::batch::options::{
    deserialize_optional_field, IndexVisibility, IsolationLevel, RequestDurability,
};
use crate::batch::query_entry::QueryEntry;

/// Batch request containing multiple queries.
///
/// Untrusted wire bytes go through
/// [`decode_db_request`](crate::wire::preflight::decode_db_request), never a
/// bare typed decode. Duplicate nested aliases are refused by the buffered
/// `QueryValue` decode, but the wire-entry caps are enforced only by the raw
/// preflight.
///
/// # Wire Format
///
/// Numeric members (see `docs/dev-artifacts/design/field-id-wire.md`, §7 and
/// the worked example): `0` id, `2` transactional, `3` isolation,
/// `4` durability, `5` index_visibility, `6` visibility_wait, `7` queries,
/// `8` return_all, `9` return_only, `10` limits. The emitted map header
/// count always equals the number of emitted members.
///
/// Tombstoned members (never emitted, refused on decode): `1` former debug
/// `name`, `11` former `interner_epochs`, `12` former `result_encoding`.
/// Member `13` `scopes` carries the request's repo scope table as an array of
/// two-element tuples `[repo, Inc]`, where `Inc` is a strict MessagePack BIN
/// of exactly 16 bytes; repo names must be unique and the declared order is
/// preserved.
///
/// # Fields
///
/// - `name`: Optional debug name; not part of the wire format
/// - `transactional`: Enable MVCC transaction semantics
/// - `queries`: Map of operation slot -> query entry
/// - `return_all`: Return all results (default: true)
/// - `return_only`: Specific operation slots to return (overrides return_all)
/// - `limits`: Security limits
/// - `isolation`: `snapshot|serializable|pessimistic` (typed enum, v4)
/// - `durability`: `buffered|synced` (typed enum, v4); the old
///   `"async_index"` string moved to `index_visibility: sync|async`
///
/// `#[non_exhaustive]`: request options grow with new batch features, so
/// downstream code must construct via [`BatchRequest::default`] plus the
/// `with_*` builders instead of struct literals, and a future field can be
/// added without breaking them.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct BatchRequest {
    /// Client-provided request ID, echoed back in the response.
    /// Used for correlating async requests with responses.
    pub id: u64,

    /// Assigned numeric slots. Debug names are kept only in local SDK metadata.
    pub name: Option<String>,

    /// Enable transactional semantics (MVCC).
    ///
    /// When true, all queries see a consistent snapshot.
    pub transactional: bool,

    /// Requested isolation level for transactional batches.
    ///
    /// - [`IsolationLevel::Snapshot`] (default) — Snapshot Isolation. Reads
    ///   see a consistent snapshot; writes use last-writer-wins.
    /// - [`IsolationLevel::Serializable`] — Serializable Snapshot Isolation.
    ///   Read-set validated at commit; concurrent write conflict → abort.
    /// - [`IsolationLevel::Pessimistic`] — level-3 locks guard concurrent
    ///   writers.
    ///
    /// Strictly typed (v4): unknown wire strings are rejected. Ignored when
    /// `transactional` is false.
    pub isolation: Option<IsolationLevel>,

    /// Per-request durability level (typed enum, v4).
    ///
    /// - [`RequestDurability::Buffered`] (default / absent) — ack after the
    ///   buffered WAL append; periodic fsync runs nominally every 250 ms
    ///   (not a hard bound), or on graceful drain.
    /// - [`RequestDurability::Synced`] — before ack, flush the durable
    ///   backing of every repo this batch touched, so a committed write
    ///   survives even an immediate hard crash.
    ///
    /// The old `"async_index"` value is REMOVED; the index-apply visibility
    /// it controlled moved to [`BatchRequest::index_visibility`].
    pub durability: Option<RequestDurability>,

    /// Index-apply visibility for transactional commits (NEW in v4).
    ///
    /// - [`IndexVisibility::Sync`] (default / absent) — index posting apply
    ///   runs inline before ack.
    /// - [`IndexVisibility::Async`] — ack after WAL fsync + data apply +
    ///   MVCC publish; index posting apply, recovery markers, WAL cleanup,
    ///   and HNSW promote run on a background task. Replaces the old
    ///   `durability: "async_index"` string. Only meaningful for
    ///   `transactional: true` batches; ignored otherwise.
    pub index_visibility: Option<IndexVisibility>,

    /// Commit-only override; VIS-1 carries it without enabling bounded waits.
    pub visibility_wait: Option<super::super::VisibilityWait>,

    /// Request-local operation slots, in declaration order.
    pub queries: TMap<OpSlot, QueryEntry>,

    /// Return all results (default: true).
    pub return_all: bool,

    /// Specific aliases to return (overrides return_all).
    pub return_only: Option<Vec<OpSlot>>,

    /// Execution limits (security).
    pub limits: BatchLimits,

    /// Per-repo interner epochs the client has cached (Stage 5-wire Part A).
    ///
    /// Keyed by repo name; value is the client's current gap-free high-water
    /// epoch for that repo's interner. The server attaches a per-repo
    /// [`InternerDelta`](super::interner_delta::InternerDelta) to the response
    /// for every entry here. Tombstoned on the wire: never emitted, and an
    /// incoming member 11 is refused.
    pub interner_epochs: TMap<String, u64>,

    // Member 12 `result_encoding` is tombstoned on the wire (§14): never
    // emitted, and an incoming member 12 (either selector) is refused. The
    // `ResultEncoding` type itself remains re-exported from the crate root
    // until consumers migrate; the DTO field is removed so external
    // struct-literal construction stays possible.
    //
    // The tombstone member slot is preserved by the private
    // [`BatchRequestWire`] representation below.
    /// Request repo scope table (§B.6, batch member 13).
    ///
    /// Outermost-batch binding of each textual repo route to a live
    /// dictionary incarnation: repo name plus the server-issued 16-byte
    /// `Inc` token. Nested batches inherit scopes and must not re-declare
    /// them, so this field defaults to empty and is emitted on the wire only
    /// when nonempty, in declared order (never sorted), and is capped at
    /// `BatchLimits::CEILING.max_queries` entries. Repo names must be
    /// unique; malformed tuple shapes, non-BIN or wrong-length incarnations
    /// and duplicate repos are refused with static diagnostics.
    pub scopes: Vec<ScopeTable>,
}

impl Default for BatchRequest {
    /// Wire-shaped defaults: `return_all` is `true` (matching the on-the-wire
    /// default, unlike a derived `Default`), limits are the security ceiling.
    fn default() -> Self {
        Self {
            id: 0,
            name: None,
            transactional: false,
            isolation: None,
            durability: None,
            index_visibility: None,
            visibility_wait: None,
            queries: TMap::default(),
            return_all: true,
            return_only: None,
            limits: BatchLimits::default(),
            interner_epochs: TMap::default(),
            scopes: Vec::new(),
        }
    }
}

impl BatchRequest {
    /// Sets `id` — the client-provided request ID echoed back in the response.
    pub fn with_id(mut self, id: u64) -> Self {
        self.id = id;
        self
    }
    /// Sets `name` — optional debug name (not part of the wire format).
    pub fn with_name(mut self, name: Option<String>) -> Self {
        self.name = name;
        self
    }
    /// Sets `transactional` — enable MVCC transaction semantics.
    pub fn with_transactional(mut self, transactional: bool) -> Self {
        self.transactional = transactional;
        self
    }
    /// Sets `isolation` — requested isolation level for transactional batches.
    pub fn with_isolation(mut self, isolation: Option<IsolationLevel>) -> Self {
        self.isolation = isolation;
        self
    }
    /// Sets `durability` — per-request durability level (typed enum, v4).
    pub fn with_durability(mut self, durability: Option<RequestDurability>) -> Self {
        self.durability = durability;
        self
    }
    /// Sets `index_visibility` — index-apply visibility for transactional commits.
    pub fn with_index_visibility(mut self, index_visibility: Option<IndexVisibility>) -> Self {
        self.index_visibility = index_visibility;
        self
    }
    /// Sets `visibility_wait` — commit-only override; VIS-1 carries it without bounded waits.
    pub fn with_visibility_wait(
        mut self,
        visibility_wait: Option<super::super::VisibilityWait>,
    ) -> Self {
        self.visibility_wait = visibility_wait;
        self
    }
    /// Sets `queries` — request-local operation slots, in declaration order.
    pub fn with_queries(mut self, queries: TMap<OpSlot, QueryEntry>) -> Self {
        self.queries = queries;
        self
    }
    /// Adds one operation slot entry, preserving declaration order.
    pub fn with_query(mut self, slot: OpSlot, entry: QueryEntry) -> Self {
        self.queries.insert(slot, entry);
        self
    }
    /// Sets `return_all` — return all results (default: `true`).
    pub fn with_return_all(mut self, return_all: bool) -> Self {
        self.return_all = return_all;
        self
    }
    /// Sets `return_only` — specific aliases to return (overrides `return_all`).
    pub fn with_return_only(mut self, return_only: Option<Vec<OpSlot>>) -> Self {
        self.return_only = return_only;
        self
    }
    /// Sets `limits` — execution limits (security).
    pub fn with_limits(mut self, limits: BatchLimits) -> Self {
        self.limits = limits;
        self
    }
    /// Sets `interner_epochs` — per-repo interner epochs the client has cached.
    pub fn with_interner_epochs(mut self, interner_epochs: TMap<String, u64>) -> Self {
        self.interner_epochs = interner_epochs;
        self
    }
    /// Sets `scopes` — request repo scope table (§B.6, batch member 13).
    pub fn with_scopes(mut self, scopes: Vec<ScopeTable>) -> Self {
        self.scopes = scopes;
        self
    }
}

impl<'de> Deserialize<'de> for BatchRequest {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        BatchRequestWire::deserialize(NumericKeys::new(deserializer)).map(BatchRequest::from_wire)
    }
}

/// Private wire representation of [`BatchRequest`]: the public DTO carries no
/// private fields (so external struct-literal construction stays possible)
/// while this shadow keeps the numeric member layout — including the retired
/// tombstone members — strictly enforced on decode.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct BatchRequestWire {
    /// Member 0. Strictly unsigned: signed integer markers (e.g. `d0 00`
    /// for zero), floats, strings and bools are refused for the request id —
    /// Serde's default `u64` callbacks would accept a non-negative signed
    /// marker by coercion.
    #[serde(deserialize_with = "deserialize_wire_id")]
    pub id: u64,

    /// Member 1 is the retired debug `name` tombstone: refused on decode.
    #[serde(default, deserialize_with = "reject_wire_name")]
    pub name: Option<String>,

    /// Member 2.
    #[serde(default)]
    pub transactional: bool,

    /// Member 3.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_isolation"
    )]
    pub isolation: Option<IsolationLevel>,

    /// Member 4.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_durability"
    )]
    pub durability: Option<RequestDurability>,

    /// Member 5.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_index_visibility"
    )]
    pub index_visibility: Option<IndexVisibility>,

    /// Member 6.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visibility_wait: Option<super::super::VisibilityWait>,

    /// Member 7.
    #[serde(deserialize_with = "deserialize_query_slots")]
    pub queries: TMap<OpSlot, QueryEntry>,

    /// Member 8.
    #[serde(default = "default_return_all")]
    pub return_all: bool,

    /// Member 9.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_strict_return_only"
    )]
    pub return_only: Option<Vec<OpSlot>>,

    /// Member 10.
    #[serde(default = "BatchLimits::default")]
    pub limits: BatchLimits,

    /// Member 11 is the retired `interner_epochs` tombstone: refused.
    #[serde(default, deserialize_with = "reject_retired_wire_member")]
    pub interner_epochs: TMap<String, u64>,

    /// Member 12 is the retired `result_encoding` tombstone: refused.
    #[serde(default, deserialize_with = "reject_retired_wire_member")]
    pub retired_result_encoding_tombstone: Option<()>,

    /// Member 13 is present vs absent on the wire: a nested batch must not
    /// re-declare scopes even as an empty array (§B.6). Top-level requests
    /// map absence to an empty public table.
    #[serde(default, deserialize_with = "deserialize_scopes")]
    pub scopes: Option<Vec<ScopeTable>>,
}

/// Nested `scopes` refusal (§B.6: a nested batch inherits the outer scope
/// table and must not re-declare member 13). Static: no untrusted bytes.
const NESTED_SCOPES: &str =
    "nested batch must not re-declare scopes (§B.6: nested batches inherit the outer scope table)";

impl BatchRequest {
    fn from_wire(wire: BatchRequestWire) -> Self {
        let BatchRequestWire {
            id,
            name,
            transactional,
            isolation,
            durability,
            index_visibility,
            visibility_wait,
            queries,
            return_all,
            return_only,
            limits,
            interner_epochs,
            retired_result_encoding_tombstone,
            scopes,
            ..
        } = wire;
        debug_assert!(
            retired_result_encoding_tombstone.is_none(),
            "retired member 12 is refused at decode"
        );
        Self {
            id,
            name,
            transactional,
            isolation,
            durability,
            index_visibility,
            visibility_wait,
            queries,
            return_all,
            return_only,
            limits,
            interner_epochs,
            scopes: scopes.unwrap_or_default(),
        }
    }

    /// Crate-private nested-batch decoder used by [`SubBatchOp`] and
    /// [`ForEachOp`](crate::batch::ops::ForEachOp): identical numeric decoding
    /// to the top-level wire decoder, plus a §B.6 refusal of any member 13
    /// presence — even an empty scopes array — because a nested batch always
    /// inherits the outer scope table.
    pub(crate) fn deserialize_nested<'de, D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let wire = BatchRequestWire::deserialize(NumericKeys::new(deserializer))?;
        if wire.scopes.is_some() {
            return Err(serde::de::Error::custom(NESTED_SCOPES));
        }
        Ok(Self::from_wire(wire))
    }
}

impl Serialize for BatchRequest {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        // Header count must equal the exact number of members written below:
        // the indexed codec sizes the map header from this `Some(_)` length.
        let optional_members = self.isolation.is_some() as usize
            + self.durability.is_some() as usize
            + self.index_visibility.is_some() as usize
            + self.visibility_wait.is_some() as usize
            + self.return_only.is_some() as usize
            + (!self.scopes.is_empty()) as usize;
        let mut map = serializer.serialize_map(Some(5 + optional_members))?;
        map.serialize_entry(&0u64, &self.id)?;
        // Member 1 is the retired debug `name` tombstone: never emitted.
        map.serialize_entry(&2u64, &self.transactional)?;
        if let Some(value) = self.isolation.as_ref() {
            map.serialize_entry(&3u64, &NumericValue(value))?;
        }
        if let Some(value) = self.durability.as_ref() {
            map.serialize_entry(&4u64, &NumericValue(value))?;
        }
        if let Some(value) = self.index_visibility.as_ref() {
            map.serialize_entry(&5u64, &NumericValue(value))?;
        }
        if let Some(value) = self.visibility_wait.as_ref() {
            map.serialize_entry(&6u64, value)?;
        }
        map.serialize_entry(&7u64, &self.queries)?;
        map.serialize_entry(&8u64, &self.return_all)?;
        if let Some(value) = self.return_only.as_ref() {
            map.serialize_entry(&9u64, value)?;
        }
        map.serialize_entry(&10u64, &NumericValue(&self.limits))?;
        // Members 11 (`interner_epochs`) and 12 (`result_encoding`) are
        // retired tombstones and are never emitted.
        if !self.scopes.is_empty() {
            map.serialize_entry(&13u64, &ScopesWire(&self.scopes))?;
        }
        map.end()
    }
}

fn reject_retired_wire_member<'de, D, T>(_: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Sized,
{
    Err(serde::de::Error::custom(
        "retired BatchRequest numeric member is not accepted on the wire",
    ))
}

/// Decodes member 13 `scopes` as a strict array of `[repo name, Inc16]`
/// scope pairs (§B.6), refusing duplicate repo names and bounding the
/// table at `BatchLimits::CEILING.max_queries` entries. Presence (even an
/// empty array) is preserved so nested batches can be refused in
/// [`BatchRequest::deserialize_nested`].
fn deserialize_scopes<'de, D>(deserializer: D) -> Result<Option<Vec<ScopeTable>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct ScopesVisitor;

    impl<'de> serde::de::Visitor<'de> for ScopesVisitor {
        type Value = Vec<ScopeTable>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("an array of [repo, Inc16] scope tuples")
        }

        fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
        where
            A: serde::de::SeqAccess<'de>,
        {
            let max_scopes = BatchLimits::CEILING.max_queries;
            // Preallocate from the sequence's actual length hint, capped at the
            // ceiling; entry 1001 is refused before it is ever pushed.
            let mut scopes = Vec::with_capacity(seq.size_hint().unwrap_or(0).min(max_scopes));
            let mut seen_repos = BTreeSet::new();
            while scopes.len() < max_scopes {
                let Some(entry) = seq.next_element::<ScopeEntry>()? else {
                    return Ok(scopes);
                };
                if !seen_repos.insert(entry.0.repo.clone()) {
                    return Err(serde::de::Error::custom(
                        "duplicate repo name in BatchRequest.scopes",
                    ));
                }
                scopes.push(entry.0);
            }
            // Ceiling reached: refuse entry 1001 before typed decoding, so no
            // repo string or BIN is materialized for it. (Raw whole-body depth
            // is checked by the entrypoint.)
            if seq.next_element::<serde::de::IgnoredAny>()?.is_some() {
                return Err(serde::de::Error::invalid_length(
                    max_scopes + 1,
                    &"no more than BatchLimits::CEILING.max_queries scope entries",
                ));
            }
            Ok(scopes)
        }
    }

    deserializer.deserialize_seq(ScopesVisitor).map(Some)
}

/// Strictly decodes the member 0 request id from an unsigned MessagePack
/// integer marker (§7: `U` — no signed marker, float, string or bool). Uses
/// `deserialize_any` so marker provenance is preserved: a signed marker
/// (`d0`..`d3`) reaches `visit_i*` and is refused instead of coercing a
/// non-negative value into `u64`.
fn deserialize_wire_id<'de, D>(deserializer: D) -> Result<u64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct WireIdVisitor;

    impl serde::de::Visitor<'_> for WireIdVisitor {
        type Value = u64;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("an unsigned request id integer")
        }

        fn visit_u8<E: serde::de::Error>(self, v: u8) -> Result<Self::Value, E> {
            Ok(u64::from(v))
        }

        fn visit_u16<E: serde::de::Error>(self, v: u16) -> Result<Self::Value, E> {
            Ok(u64::from(v))
        }

        fn visit_u32<E: serde::de::Error>(self, v: u32) -> Result<Self::Value, E> {
            Ok(u64::from(v))
        }

        fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Self::Value, E> {
            Ok(v)
        }

        fn visit_u128<E: serde::de::Error>(self, v: u128) -> Result<Self::Value, E> {
            u64::try_from(v)
                .map_err(|_| serde::de::Error::custom("request id out of the unsigned wire range"))
        }
    }

    deserializer.deserialize_any(WireIdVisitor)
}

/// Strict member 9 `return_only`: an optional array of unsigned operation
/// slot markers, capped at `BatchLimits::CEILING.max_queries` entries.
/// Each element decodes through the marker-faithful [`StrictOpSlot`] route
/// so signed markers are refused.
fn deserialize_strict_return_only<'de, D>(deserializer: D) -> Result<Option<Vec<OpSlot>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct ReturnOnlyVisitor;

    impl<'de> serde::de::Visitor<'de> for ReturnOnlyVisitor {
        type Value = Option<Vec<OpSlot>>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("an optional array of unsigned operation slots")
        }

        fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_some<D: serde::Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
            struct SlotsVisitor;

            impl<'de> serde::de::Visitor<'de> for SlotsVisitor {
                type Value = Vec<OpSlot>;

                fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                    f.write_str("an array of unsigned operation slots")
                }

                fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
                where
                    A: serde::de::SeqAccess<'de>,
                {
                    let cap = BatchLimits::CEILING.max_queries;
                    let mut slots = Vec::with_capacity(seq.size_hint().unwrap_or(0).min(cap));
                    while slots.len() < cap {
                        let Some(StrictOpSlot(slot)) = seq.next_element::<StrictOpSlot>()? else {
                            return Ok(slots);
                        };
                        slots.push(slot);
                    }
                    if seq.next_element::<serde::de::IgnoredAny>()?.is_some() {
                        return Err(serde::de::Error::invalid_length(
                            cap + 1,
                            &"no more than BatchLimits::CEILING.max_queries slots",
                        ));
                    }
                    Ok(slots)
                }
            }

            d.deserialize_seq(SlotsVisitor).map(Some)
        }
    }

    deserializer.deserialize_option(ReturnOnlyVisitor)
}

/// Locally strict slot wrapper: unlike a derived key type, its visitor
/// accepts only unsigned MessagePack integer callbacks, rejecting
/// signed markers (e.g. `d0 00` for 0), floats, strings, bytes, bools,
/// nil, sequences and maps via Serde's default visitor errors.
struct StrictOpSlot(OpSlot);

impl<'de> Deserialize<'de> for StrictOpSlot {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct SlotVisitor;

        impl<'de> serde::de::Visitor<'de> for SlotVisitor {
            type Value = StrictOpSlot;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an unsigned operation slot integer")
            }

            fn visit_u8<E>(self, v: u8) -> Result<Self::Value, E>
            where
                E: serde::de::Error,
            {
                Ok(StrictOpSlot(OpSlot(u64::from(v))))
            }

            fn visit_u16<E>(self, v: u16) -> Result<Self::Value, E>
            where
                E: serde::de::Error,
            {
                Ok(StrictOpSlot(OpSlot(u64::from(v))))
            }

            fn visit_u32<E>(self, v: u32) -> Result<Self::Value, E>
            where
                E: serde::de::Error,
            {
                Ok(StrictOpSlot(OpSlot(u64::from(v))))
            }

            fn visit_u64<E>(self, v: u64) -> Result<Self::Value, E>
            where
                E: serde::de::Error,
            {
                Ok(StrictOpSlot(OpSlot(v)))
            }

            fn visit_u128<E>(self, v: u128) -> Result<Self::Value, E>
            where
                E: serde::de::Error,
            {
                u64::try_from(v)
                    .map(|v| StrictOpSlot(OpSlot(v)))
                    .map_err(|_| {
                        serde::de::Error::invalid_value(
                            serde::de::Unexpected::Other("an operation slot outside the u64 range"),
                            &"an unsigned operation slot within u64 range",
                        )
                    })
            }
        }

        deserializer.deserialize_any(SlotVisitor)
    }
}

/// Strict member 7 `queries` slot map: unsigned MessagePack integer keys
/// only, duplicate slots refused before any [`BatchRequest`] is returned,
/// and the entry count capped at `BatchLimits::CEILING.max_queries` before
/// the 1001st value is decoded. This protects direct typed `wire_decode`,
/// not just the outer raw preflight.
fn deserialize_query_slots<'de, D>(deserializer: D) -> Result<TMap<OpSlot, QueryEntry>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct QuerySlotsVisitor;

    impl<'de> serde::de::Visitor<'de> for QuerySlotsVisitor {
        type Value = TMap<OpSlot, QueryEntry>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a map of unsigned operation slots to query entries")
        }

        fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
        where
            A: serde::de::MapAccess<'de>,
        {
            let cap = BatchLimits::CEILING.max_queries;
            // Preallocate from the map's actual length hint, clamped to the
            // ceiling; entry 1001 is refused before it is ever decoded.
            let mut queries = TMap::default();
            queries.reserve(map.size_hint().unwrap_or(0).min(cap));
            while queries.len() < cap {
                let Some((StrictOpSlot(slot), entry)) =
                    map.next_entry::<StrictOpSlot, QueryEntry>()?
                else {
                    return Ok(queries);
                };
                if queries.insert(slot, entry).is_some() {
                    return Err(serde::de::Error::custom(
                        "duplicate operation slot in BatchRequest.queries",
                    ));
                }
            }
            // Ceiling reached: refuse the key of entry 1001 before its value
            // is decoded, so no untrusted bytes are materialized for it.
            if map.next_key::<StrictOpSlot>()?.is_some() {
                return Err(serde::de::Error::invalid_length(
                    cap + 1,
                    &"no more than BatchLimits::CEILING.max_queries query slots",
                ));
            }
            Ok(queries)
        }
    }

    deserializer.deserialize_map(QuerySlotsVisitor)
}

/// A strict MessagePack STR repo name for `ScopeEntry`.
///
/// rmp-serde 1.3.1 routes `deserialize_string` through `deserialize_any`:
/// a BIN payload reaches the visitor's byte callbacks, and serde's stock
/// `StringVisitor::visit_bytes` silently accepts any valid-UTF-8 byte
/// buffer, so plain `String` admits a valid-UTF-8 BIN as a repo name.
/// This seed uses a visitor that implements ONLY the string callbacks and
/// no byte callbacks: serde's default `visit_bytes`/`visit_byte_buf`
/// reject BIN outright, and rmp-serde's invalid-UTF-8 STR fallback into
/// those byte callbacks is likewise rejected (surfaced as
/// `Error::Utf8Error`). Only a genuine STR marker with valid UTF-8
/// content decodes.
struct StrictRepoSeed;

impl<'de> serde::de::DeserializeSeed<'de> for StrictRepoSeed {
    type Value = String;

    fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct RepoVisitor;

        impl<'de> serde::de::Visitor<'de> for RepoVisitor {
            type Value = String;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a MessagePack STR repo name")
            }

            fn visit_str<E>(self, v: &str) -> Result<Self::Value, E>
            where
                E: serde::de::Error,
            {
                Ok(v.to_owned())
            }

            fn visit_borrowed_str<E>(self, v: &'de str) -> Result<Self::Value, E>
            where
                E: serde::de::Error,
            {
                Ok(v.to_owned())
            }

            fn visit_string<E>(self, v: String) -> Result<Self::Value, E>
            where
                E: serde::de::Error,
            {
                Ok(v)
            }
            // Deliberately no visit_bytes/visit_byte_buf: serde's defaults
            // reject them with invalid_type, which is what makes BIN and
            // invalid-UTF-8 STR unrecoverable here.
        }

        deserializer.deserialize_string(RepoVisitor)
    }
}

/// One wire scope tuple, decoded strictly into a [`ScopeTable`].
struct ScopeEntry(ScopeTable);

impl<'de> Deserialize<'de> for ScopeEntry {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct EntryVisitor;

        impl<'de> serde::de::Visitor<'de> for EntryVisitor {
            type Value = ScopeTable;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a two-element [repo, Inc16] scope tuple")
            }

            fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
            where
                A: serde::de::SeqAccess<'de>,
            {
                let repo = seq.next_element_seed(StrictRepoSeed)?.ok_or_else(|| {
                    serde::de::Error::custom("scope tuple must have exactly two members")
                })?;
                let incarnation: Inc16 = seq.next_element()?.ok_or_else(|| {
                    serde::de::Error::custom("scope tuple must have exactly two members")
                })?;
                if seq.next_element::<serde::de::IgnoredAny>()?.is_some() {
                    return Err(serde::de::Error::custom(
                        "scope tuple must have exactly two members",
                    ));
                }
                Ok(ScopeTable {
                    repo,
                    incarnation: incarnation.0,
                })
            }
        }

        deserializer.deserialize_seq(EntryVisitor).map(ScopeEntry)
    }
}

/// A MessagePack BIN of exactly 16 bytes (`Inc`) — best-effort strict.
///
/// NOTE: rmp-serde 1.3.1's `read_str_data` falls back to the visitor's
/// byte callbacks when a STR payload is not valid UTF-8, so a
/// 16-byte *invalid-UTF-8* STR is indistinguishable from a real BIN at
/// this typed DTO layer. Enforcing BIN-marker-only therefore requires a
/// raw-marker preflight (rmp::decode::read_marker on the raw frame,
/// outside the serde write set); see Inc16 decode tests.
struct Inc16(Vec<u8>);

impl<'de> Deserialize<'de> for Inc16 {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct IncVisitor;

        impl<'de> serde::de::Visitor<'de> for IncVisitor {
            type Value = Inc16;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a 16-byte MessagePack BIN incarnation token")
            }

            fn visit_bytes<E>(self, v: &[u8]) -> Result<Self::Value, E>
            where
                E: serde::de::Error,
            {
                if v.len() != 16 {
                    return Err(serde::de::Error::custom(
                        "scope incarnation must be a BIN of exactly 16 bytes",
                    ));
                }
                Ok(Inc16(v.to_vec()))
            }

            fn visit_byte_buf<E>(self, v: Vec<u8>) -> Result<Self::Value, E>
            where
                E: serde::de::Error,
            {
                if v.len() != 16 {
                    return Err(serde::de::Error::custom(
                        "scope incarnation must be a BIN of exactly 16 bytes",
                    ));
                }
                Ok(Inc16(v))
            }
        }

        deserializer.deserialize_bytes(IncVisitor)
    }
}

/// Validated wire view of a nonempty `scopes` table: array of
/// `[repo, Inc]` tuples in declared order.
struct ScopesWire<'a>(&'a [ScopeTable]);

impl Serialize for ScopesWire<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        // Ceiling-bound before writing anything (decode enforces the same
        // bound, but the DTO can also be built by hand).
        let max_scopes = BatchLimits::CEILING.max_queries;
        if self.0.len() > max_scopes {
            return Err(serde::ser::Error::custom(
                "BatchRequest.scopes exceeds BatchLimits::CEILING.max_queries entries",
            ));
        }
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        for entry in self.0 {
            if entry.incarnation.len() != 16 {
                return Err(serde::ser::Error::custom(
                    "scope incarnation must be exactly 16 bytes",
                ));
            }
            if !seen.insert(entry.repo.as_str()) {
                return Err(serde::ser::Error::custom(
                    "duplicate repo name in BatchRequest.scopes",
                ));
            }
        }
        let mut seq = serializer.serialize_seq(Some(self.0.len()))?;
        for entry in self.0 {
            seq.serialize_element(&ScopeWire(entry))?;
        }
        seq.end()
    }
}

/// One `[repo, Inc]` wire tuple with a strict BIN incarnation.
struct ScopeWire<'a>(&'a ScopeTable);

impl Serialize for ScopeWire<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut tuple = serializer.serialize_tuple(2)?;
        tuple.serialize_element(&self.0.repo)?;
        tuple.serialize_element(&Bin16(&self.0.incarnation))?;
        tuple.end()
    }
}

/// Serializes bytes as a MessagePack BIN, never as an integer array.
struct Bin16<'a>(&'a [u8]);

impl Serialize for Bin16<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bytes(self.0)
    }
}

fn reject_wire_name<'de, D>(_: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Err(serde::de::Error::custom(
        "BatchRequest.name is local metadata and is not accepted on the wire",
    ))
}

fn deserialize_durability<'de, D>(deserializer: D) -> Result<Option<RequestDurability>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    deserialize_optional_field(deserializer, "durability")
}

fn deserialize_isolation<'de, D>(deserializer: D) -> Result<Option<IsolationLevel>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    deserialize_optional_field(deserializer, "isolation")
}

fn deserialize_index_visibility<'de, D>(
    deserializer: D,
) -> Result<Option<IndexVisibility>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    deserialize_optional_field(deserializer, "index_visibility")
}

fn default_return_all() -> bool {
    true
}
