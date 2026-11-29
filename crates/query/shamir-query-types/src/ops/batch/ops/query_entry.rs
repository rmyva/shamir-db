//! [`QueryEntry`] — a single operation slot inside a [`BatchRequest`], plus
//! the [`distinct_repos`] / [`collect_required_access`] helpers that inspect
//! a map of entries.

use serde::ser::SerializeStruct;
use serde::{Deserialize, Serialize};
use shamir_collections::{TFxSet, TMap};
use shamir_types::access::{Action, ResourcePath};

use crate::filter::Filter;
use crate::read::ReadQuery;
use crate::write::{DeleteOp, InsertOp, SetOp, UpdateOp};

use crate::batch::batch_op::BatchOp;
use crate::batch::tree_visitor::BatchTreeVisitor;

/// Operation entry for batch requests.
///
/// Used as the value in the `queries` map where the key is the alias.
///
/// # Examples
///
/// ```text
/// // Query
/// { "from": "users", "where": { "op": "eq", "field": "status", "value": "active" } }
///
/// // Insert
/// { "insert_into": "users", "values": [{ "name": "Alice" }] }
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
    pub return_result: bool,
    /// Explicit ordering dependencies.
    pub after: Vec<String>,
    /// Conditional-execution gate.
    pub when: Option<Filter>,
    /// Abort the enclosing transactional batch if this entry would be skipped.
    pub abort_on_skip: bool,
}

#[derive(Serialize, Deserialize)]
struct NamedQueryEntry {
    #[serde(flatten)]
    op: BatchOp,
    #[serde(default = "default_return")]
    return_result: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    after: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    when: Option<Filter>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    abort_on_skip: bool,
}

impl Serialize for QueryEntry {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if !crate::wire::codec::mode::is_wire_mode() {
            return NamedQueryEntry {
                op: self.op.clone(),
                return_result: self.return_result,
                after: self.after.clone(),
                when: self.when.clone(),
                abort_on_skip: self.abort_on_skip,
            }
            .serialize(serializer);
        }
        let emitted = 2
            + usize::from(!self.after.is_empty())
            + usize::from(self.when.is_some())
            + usize::from(self.abort_on_skip);
        let mut state = serializer.serialize_struct("QueryEntry", emitted)?;
        state.serialize_field("op", &self.op)?;
        state.serialize_field("return_result", &self.return_result)?;
        if self.after.is_empty() {
            state.skip_field("after")?;
        } else {
            state.serialize_field("after", &self.after)?;
        }
        if let Some(when) = &self.when {
            state.serialize_field("when", when)?;
        } else {
            state.skip_field("when")?;
        }
        if self.abort_on_skip {
            state.serialize_field("abort_on_skip", &self.abort_on_skip)?;
        } else {
            state.skip_field("abort_on_skip")?;
        }
        state.end()
    }
}

impl<'de> Deserialize<'de> for QueryEntry {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if !crate::wire::codec::mode::is_wire_mode() {
            let entry = NamedQueryEntry::deserialize(deserializer)?;
            return Ok(Self {
                op: entry.op,
                return_result: entry.return_result,
                after: entry.after,
                when: entry.when,
                abort_on_skip: entry.abort_on_skip,
            });
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct WireQueryEntry {
            op: BatchOp,
            #[serde(default = "default_return")]
            return_result: bool,
            #[serde(default)]
            after: Vec<String>,
            #[serde(default)]
            when: Option<Filter>,
            #[serde(default)]
            abort_on_skip: bool,
        }
        let entry = WireQueryEntry::deserialize(deserializer)?;
        Ok(Self {
            op: entry.op,
            return_result: entry.return_result,
            after: entry.after,
            when: entry.when,
            abort_on_skip: entry.abort_on_skip,
        })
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
    /// Write classification for each root alias, including static nested bodies.
    pub writes: TMap<String, bool>,
    /// Repositories referenced by data operations at any depth.
    pub repos: TFxSet<String>,
    /// Unique access requirements in first-encounter order.
    pub required_access: Vec<(Action, ResourcePath)>,
}

impl RequestMetadata {
    /// Collect root metadata without evaluating runtime gates or loop lengths.
    pub fn collect(queries: &TMap<String, QueryEntry>, db: &str) -> Self {
        let mut metadata = Self {
            writes: TMap::default(),
            repos: TFxSet::default(),
            required_access: Vec::new(),
        };
        let mut seen = TFxSet::default();
        let mut root = None;
        for visit in BatchTreeVisitor::new(queries) {
            if visit.depth == 0 {
                metadata.writes.insert(visit.alias.to_owned(), false);
                root = Some(visit.alias);
            }
            if visit.entry.op.is_write_leaf() {
                if let Some(value) = root.and_then(|alias| metadata.writes.get_mut(alias)) {
                    *value = true;
                }
            }
            if let Some(table) = visit.entry.op.table_ref() {
                metadata.repos.insert(table.repo.clone());
            }
            if let Some(access) = visit.entry.op.required_access(db) {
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
pub fn distinct_repos(queries: &TMap<String, QueryEntry>) -> TFxSet<String> {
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
    queries: &TMap<String, QueryEntry>,
    db: &str,
) -> Vec<(Action, ResourcePath)> {
    BatchTreeVisitor::new(queries)
        .filter_map(|visit| visit.entry.op.required_access(db))
        .collect()
}
