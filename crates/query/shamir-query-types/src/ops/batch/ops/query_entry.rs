//! [`QueryEntry`] — a single operation slot inside a [`BatchRequest`], plus
//! the [`distinct_repos`] / [`collect_required_access`] helpers that inspect
//! a map of entries.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use shamir_collections::{TFxSet, TMap};
use shamir_types::access::{Action, ResourcePath};

use crate::filter::Filter;
use crate::read::{OpSlot, ReadQuery};
use crate::wire::codec::is_wire_mode;
use crate::write::{DeleteOp, InsertOp, SetOp, UpdateOp};

use crate::batch::batch_op::BatchOp;
use crate::batch::tree_visitor::BatchTreeVisitor;

/// Operation entry for batch requests.
///
/// Used as the value in the `queries` map where the key is the operation slot.
///
/// # Examples
///
/// ```text
/// // Query
/// { "from": "users", "where": { "op": "eq", "field": "status", "value": "active" } }
///
/// // Update
/// { "update": "users", "where": { "op": "eq", "field": "id", "value": 1 }, "set": { "name": "Bob" } }
///
/// // Set (upsert)
/// { "set": "users", "key": { "id": 1 }, "value": { "name": "Charlie" } }
///
/// // Delete
/// { "delete_from": "users", "where": { "op": "eq", "field": "id", "value": 1 } }
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct QueryEntry {
    /// The operation to execute (flattened for shorthand syntax).
    pub op: BatchOp,

    /// Whether to include this result in the response.
    ///
    /// - `true` (default): Include in `results`
    /// - `false`: Exclude (useful for intermediate queries)
    pub return_result: bool,

    /// Explicit ordering dependencies: operation slots (in this batch) that MUST
    /// execute before this entry. Complements the auto-extracted typed query
    /// dependencies. Enables DDL→DML ordering (e.g. insert after create_table).
    pub after: Vec<OpSlot>,

    /// Conditional-execution gate (Epic03/B, #645). When present, the op
    /// executes iff `filter` evaluates to `true` against an empty synthetic
    /// record (only typed query references/functions/parameters/literals are
    /// meaningful — see
    /// `docs/dev-artifacts/design/oql-03-conditional-execution-adr.md`
    /// Decision 1). `None` (the default) is today's unconditional-execution
    /// behavior — omitted from the wire for full backward compatibility.
    pub when: Option<Filter>,

    /// Abort the enclosing transactional batch if this entry would be skipped.
    pub abort_on_skip: bool,
}

#[derive(Serialize)]
struct NamedEntryRef<'a> {
    #[serde(flatten)]
    op: &'a BatchOp,
    #[serde(default = "default_return")]
    return_result: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    after: &'a Vec<OpSlot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    when: Option<&'a Filter>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    abort_on_skip: bool,
}

#[derive(Deserialize)]
struct NamedEntryOwned {
    #[serde(flatten)]
    op: BatchOp,
    #[serde(default = "default_return")]
    return_result: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    after: Vec<OpSlot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    when: Option<Filter>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    abort_on_skip: bool,
}

#[derive(Serialize)]
struct WireEntryRef<'a> {
    op: &'a BatchOp,
    return_result: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    after: &'a Vec<OpSlot>,
    // Filter is converted on another line; keep this closed boundary at None in numeric oracles.
    #[serde(skip_serializing_if = "Option::is_none")]
    when: Option<&'a Filter>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    abort_on_skip: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireEntryOwned {
    op: BatchOp,
    #[serde(default = "default_return")]
    return_result: bool,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "deserialize_strict_after"
    )]
    after: Vec<OpSlot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    when: Option<Filter>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    abort_on_skip: bool,
}

/// Strict wire decoding for `WireEntryOwned::after`: only an actual
/// MessagePack array of unsigned integer markers (positive fixint or
/// uint8/16/32/64) is accepted. Signed, float, text, bool and BIN elements
/// are refused, and a BIN payload standing in for the array is refused
/// outright instead of being visited as byte elements.
fn deserialize_strict_after<'de, D>(deserializer: D) -> Result<Vec<OpSlot>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct AfterVisitor;

    impl<'de> serde::de::Visitor<'de> for AfterVisitor {
        type Value = Vec<OpSlot>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("an array of unsigned integer operation slots")
        }

        fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
        where
            A: serde::de::SeqAccess<'de>,
        {
            let mut slots = Vec::new();
            while let Some(slot) = seq.next_element::<StrictSlot>()? {
                slots.push(slot.0);
            }
            Ok(slots)
        }
    }

    deserializer.deserialize_any(AfterVisitor)
}

/// One array element of `after`, decoded strictly from an unsigned integer
/// marker into [`OpSlot`]. Signed integer markers (`d0`..`d3`), floats,
/// text, bools and other shapes are refused.
struct StrictSlot(OpSlot);

impl<'de> Deserialize<'de> for StrictSlot {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct SlotVisitor;

        impl<'de> serde::de::Visitor<'de> for SlotVisitor {
            type Value = StrictSlot;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("an unsigned integer operation slot")
            }

            fn visit_u64<E>(self, v: u64) -> Result<Self::Value, E>
            where
                E: serde::de::Error,
            {
                Ok(StrictSlot(OpSlot(v)))
            }
        }

        deserializer.deserialize_any(SlotVisitor)
    }
}

impl Serialize for QueryEntry {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if is_wire_mode() {
            WireEntryRef {
                op: &self.op,
                return_result: self.return_result,
                after: &self.after,
                when: self.when.as_ref(),
                abort_on_skip: self.abort_on_skip,
            }
            .serialize(serializer)
        } else {
            NamedEntryRef {
                op: &self.op,
                return_result: self.return_result,
                after: &self.after,
                when: self.when.as_ref(),
                abort_on_skip: self.abort_on_skip,
            }
            .serialize(serializer)
        }
    }
}

impl<'de> Deserialize<'de> for QueryEntry {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let entry = if is_wire_mode() {
            let entry = WireEntryOwned::deserialize(deserializer)?;
            QueryEntry {
                op: entry.op,
                return_result: entry.return_result,
                after: entry.after,
                when: entry.when,
                abort_on_skip: entry.abort_on_skip,
            }
        } else {
            let entry = NamedEntryOwned::deserialize(deserializer)?;
            QueryEntry {
                op: entry.op,
                return_result: entry.return_result,
                after: entry.after,
                when: entry.when,
                abort_on_skip: entry.abort_on_skip,
            }
        };
        Ok(entry)
    }
}

fn default_return() -> bool {
    true
}

impl From<ReadQuery> for QueryEntry {
    fn from(query: ReadQuery) -> Self {
        QueryEntry {
            op: BatchOp::Read(query),
            return_result: true,
            after: Vec::new(),
            when: None,
            abort_on_skip: false,
        }
    }
}

impl From<ReadQuery> for BatchOp {
    fn from(q: ReadQuery) -> Self {
        BatchOp::Read(q)
    }
}

impl From<InsertOp> for BatchOp {
    fn from(i: InsertOp) -> Self {
        BatchOp::Insert(i)
    }
}

impl From<UpdateOp> for BatchOp {
    fn from(u: UpdateOp) -> Self {
        BatchOp::Update(u)
    }
}

impl From<SetOp> for BatchOp {
    fn from(s: SetOp) -> Self {
        BatchOp::Set(s)
    }
}

impl From<DeleteOp> for BatchOp {
    fn from(d: DeleteOp) -> Self {
        BatchOp::Delete(d)
    }
}

/// Metadata derived from one static preorder walk of a root request.
#[derive(Debug, Clone)]
pub struct RequestMetadata {
    /// Write classification for each root operation slot, including static nested bodies.
    pub writes: TMap<OpSlot, bool>,
    /// Repositories referenced by data operations at any depth.
    pub repos: TFxSet<String>,
    /// Unique access requirements in first-encounter order.
    pub required_access: Vec<(Action, ResourcePath)>,
}

impl RequestMetadata {
    /// Collect root metadata without evaluating runtime gates or loop lengths.
    pub fn collect(queries: &TMap<OpSlot, QueryEntry>, db: &str) -> Self {
        let mut metadata = Self {
            writes: TMap::default(),
            repos: TFxSet::default(),
            required_access: Vec::new(),
        };
        let mut seen = TFxSet::default();
        let mut root = None;
        for visit in BatchTreeVisitor::new(queries) {
            if visit.depth == 0 {
                metadata.writes.insert(*visit.op, false);
                root = Some(*visit.op);
            }
            if visit.entry.op.is_write_leaf() {
                if let Some(value) = root.and_then(|slot| metadata.writes.get_mut(&slot)) {
                    *value = true;
                }
            }
            if let Some(table) = visit.entry.op.table_ref() {
                metadata.repos.insert(table.repo.clone());
            }
            // #2196: ops needing MORE than their primary action (an insert
            // with `on_conflict` also READS the existing row) append their
            // additional requirements here, deduplicated by the same `seen`
            // set. `required_access` itself stays untouched, so plain
            // inserts keep their Create-only classification.
            let mut access: Vec<_> = visit.entry.op.required_access(db).into_iter().collect();
            access.extend(visit.entry.op.additional_required_access(db));
            for access in access {
                if seen.insert(access.clone()) {
                    metadata.required_access.push(access);
                }
            }
        }
        metadata
    }
}

/// Returns the set of distinct repository names referenced by the
/// data queries in `queries`. Admin ops (which return `none` from
/// `BatchOp::table_ref`) do not contribute. `BatchOp::Batch`/`BatchOp::
/// ForEach` bodies ARE walked iteratively (#660): a nested sub-batch/loop
/// body executes WITHIN the outer transaction (Epic04 ADR Decision 4 — an
/// iteration failure aborts the whole tx batch), so the repos its ops touch
/// genuinely participate in the OUTER batch's cross-repo scope and must be
/// visible to the cross-repo guard. Note `BatchOp::table_ref()` itself still
/// returns `None` for both variants — a single `Option<&TableRef>` cannot
/// express a nested body's multiple tables; the walk lives here.
///
/// Used by the executor to enforce the cross-repo guard for
/// transactional batches (Stage 4.C).
pub fn distinct_repos(queries: &TMap<OpSlot, QueryEntry>) -> TFxSet<String> {
    let mut repos = TFxSet::default();
    for visit in BatchTreeVisitor::new(queries) {
        if let Some(tr) = visit.entry.op.table_ref() {
            repos.insert(tr.repo.clone());
        }
    }
    repos
}

/// Iteratively collect every `(Action, ResourcePath)` authorization
/// requirement across the WHOLE query tree — including inside nested
/// `Batch`/`ForEach` bodies, at any depth. This is the single source of
/// truth the per-op authorization pre-check loops (`ShamirDb::execute_as` /
/// `tx_execute_as`) must use instead of a flat, one-level walk — a flat
/// walk sees `None` for `Batch`/`ForEach` (they have no `table_ref()`) and
/// silently skips whatever tables their nested body actually touches (the
/// #660-class bug, but for authorization instead of repo detection: an
/// actor with permission on SOME tables but not a forbidden one could
/// read/write the forbidden table by simply wrapping the op in a
/// top-level `Batch`/`ForEach`, since the inner op's own
/// `required_access()` was never consulted).
pub fn collect_required_access(
    queries: &TMap<OpSlot, QueryEntry>,
    db: &str,
) -> Vec<(Action, ResourcePath)> {
    BatchTreeVisitor::new(queries)
        .flat_map(|visit| {
            let mut access: Vec<_> = visit.entry.op.required_access(db).into_iter().collect();
            // #2196: `on_conflict` inserts additionally READ the existing
            // row — append the extra requirement (see
            // `BatchOp::additional_required_access`).
            access.extend(visit.entry.op.additional_required_access(db));
            access
        })
        .collect()
}
