use serde_bytes::ByteBuf;
use shamir_funclib::registry::{FnEntry, ScalarResult};
use shamir_funclib::scalar_resolver::{ScalarResolver, UserScalarLayer};
use shamir_query_builder::dict::LocalFieldDictionary;
use shamir_query_builder::write;
use shamir_query_builder::write::FieldResolver;
use shamir_query_types::batch::{
    BatchLimits, BatchOp, BatchRequest, BatchResponse, ForEachOp, QueryEntry, SubBatchOp,
};
use shamir_query_types::filter::{Filter, FilterValue, FnCall};
use shamir_query_types::read::query_result::QueryResultValue;
use shamir_query_types::read::{
    BindingSlot, FieldId, FieldTarget, IdPath, NavStep, OpSlot, QueryRecord, QueryResult, ReadQuery,
};
use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::write::DVal;
use shamir_query_types::write::InsertOp;
use shamir_storage::error::DbResult;
use shamir_types::types::value::QueryValue;

use crate::db_instance::db_instance::DbInstance;
use crate::query::batch::{BatchResolver, TableResolver};
use crate::query::TableRef;
use crate::repo::repo_types::BoxRepoFactory;
use crate::repo::{RepoConfig, RepoInstance};
use crate::table::{TableConfig, TableManager};
use shamir_query_types::read::ScopeTable;

// ============================================================================
// Shared infrastructure
// ============================================================================

pub(super) struct TestResolver {
    pub(super) db: DbInstance,
}

#[async_trait::async_trait]
impl TableResolver for TestResolver {
    async fn resolve(&self, table_ref: &TableRef) -> DbResult<TableManager> {
        self.db.get_table("default", &table_ref.table).await
    }
}

#[async_trait::async_trait]
impl BatchResolver for TestResolver {
    async fn resolve_repo(&self, _repo_name: &str) -> DbResult<crate::tx::RepoCore> {
        self.db
            .get_repo("default")
            .map(|repo| repo.core.clone())
            .ok_or_else(|| {
                shamir_storage::error::DbError::NotFound("repo 'default' not found".into())
            })
    }
}

pub(super) async fn setup() -> TestResolver {
    let repo_config = RepoConfig {
        name: "default".to_string(),
        factory: BoxRepoFactory::in_memory(),
        tables: vec![TableConfig::new("users"), TableConfig::new("orders")],
    };
    let db = DbInstance::with_repos(vec![repo_config]).await.unwrap();
    TestResolver { db }
}

pub(super) struct TxTestResolver {
    pub(super) repo: RepoInstance,
}

#[async_trait::async_trait]
impl TableResolver for TxTestResolver {
    async fn resolve(&self, table_ref: &TableRef) -> DbResult<TableManager> {
        self.repo.get_table(&table_ref.table).await
    }
}

#[async_trait::async_trait]
impl BatchResolver for TxTestResolver {
    async fn resolve_repo(&self, _repo_name: &str) -> DbResult<crate::tx::RepoCore> {
        Ok(self.repo.core.clone())
    }
}

// ============================================================================
// Fix 2 — resolver variant with a user-registered scalar for over tests.
// ============================================================================

/// Build a ScalarResolver with a user-registered scalar `my_double`.
pub(super) fn resolver_with_user_scalar() -> ScalarResolver {
    let layer = UserScalarLayer::new();
    layer.register(
        "my_double",
        FnEntry::pure(
            |args: &[QueryValue]| -> ScalarResult {
                match &args[0] {
                    QueryValue::Int(n) => Ok(QueryValue::Int(n * 2)),
                    _ => Err(shamir_funclib::registry::ScalarError::new("type_mismatch")),
                }
            },
            1,
            Some(1),
        ),
    );
    // A second scalar that returns a singleton List — used by the
    // `for_each` `over` test, where `over` must resolve to a list.
    layer.register(
        "make_singleton_list",
        FnEntry::pure(
            |args: &[QueryValue]| -> ScalarResult {
                match &args[0] {
                    QueryValue::Int(n) => Ok(QueryValue::List(vec![QueryValue::Int(*n)])),
                    _ => Err(shamir_funclib::registry::ScalarError::new("type_mismatch")),
                }
            },
            1,
            Some(1),
        ),
    );
    ScalarResolver::new(std::sync::Arc::new(layer))
}

pub(super) struct TestResolverWithScalars {
    pub(super) db: DbInstance,
    scalars: ScalarResolver,
}

#[async_trait::async_trait]
impl TableResolver for TestResolverWithScalars {
    async fn resolve(&self, table_ref: &TableRef) -> DbResult<TableManager> {
        self.db.get_table("default", &table_ref.table).await
    }

    fn scalar_resolver(&self) -> ScalarResolver {
        self.scalars.clone()
    }
}

#[async_trait::async_trait]
impl BatchResolver for TestResolverWithScalars {
    async fn resolve_repo(&self, _repo_name: &str) -> DbResult<crate::tx::RepoCore> {
        self.db
            .get_repo("default")
            .map(|repo| repo.core.clone())
            .ok_or_else(|| {
                shamir_storage::error::DbError::NotFound("repo 'default' not found".into())
            })
    }
}

pub(super) async fn setup_with_scalars() -> TestResolverWithScalars {
    let repo_config = RepoConfig {
        name: "default".to_string(),
        factory: BoxRepoFactory::in_memory(),
        tables: vec![TableConfig::new("users"), TableConfig::new("orders")],
    };
    let db = DbInstance::with_repos(vec![repo_config]).await.unwrap();
    TestResolverWithScalars {
        db,
        scalars: resolver_with_user_scalar(),
    }
}

// ============================================================================
// FK1 helpers — dictionaries, slots, id-keyed rows, typed results
// ============================================================================

/// Intern `names` in `table`'s own interner (the owning repo's real
/// dictionary — no text resolver bypass) and record spelling → `FieldId`
/// into `dict`. Ids are the published interner ids, exactly what the
/// execution engine resolves filters/rows against.
pub(super) async fn intern_ids(
    db: &DbInstance,
    table: &str,
    names: &[&str],
    dict: &mut LocalFieldDictionary,
) {
    let tbl = db.get_table("default", table).await.unwrap();
    intern_into(&tbl, names, dict).await;
}

/// [`intern_ids`] for a repo-scoped resolver's tables.
pub(super) async fn intern_ids_repo(
    repo: &RepoInstance,
    table: &str,
    names: &[&str],
    dict: &mut LocalFieldDictionary,
) {
    let tbl = repo.get_table(table).await.unwrap();
    intern_into(&tbl, names, dict).await;
}

async fn intern_into(tbl: &TableManager, names: &[&str], dict: &mut LocalFieldDictionary) {
    let interner = tbl.interner().get().await.unwrap();
    for name in names {
        let key = interner
            .touch_ind(name)
            .unwrap_or_else(|_| panic!("failed to intern field {name:?}"))
            .into_key();
        dict.touch(
            name,
            FieldId::new(key.id()).unwrap_or_else(|| panic!("field {name:?} has id 0")),
        )
        .unwrap();
    }
    tbl.interner().persist().await.unwrap();
}

/// An empty scope: usable for rows that carry no textual spellings
/// (id-keyed msgpack rows only).
pub(super) fn empty_scope() -> LocalFieldDictionary {
    LocalFieldDictionary::new()
}

// ── QueryEntry / BatchRequest construction ─────────────────────────────

/// An entry that returns its result (default shape).
pub(super) fn entry(op: BatchOp) -> QueryEntry {
    QueryEntry {
        op,
        return_result: true,
        abort_on_skip: false,
        after: Vec::new(),
        when: None,
    }
}

/// An entry with explicit `after` ordering slots.
pub(super) fn entry_after(op: BatchOp, after: &[u64]) -> QueryEntry {
    let mut e = entry(op);
    e.after = after.iter().map(|&slot| OpSlot(slot)).collect();
    e
}

/// An entry excluded from the response (`return_result: false`).
pub(super) fn entry_silent(op: BatchOp) -> QueryEntry {
    let mut e = entry(op);
    e.return_result = false;
    e
}

/// Assemble a `BatchRequest` with op slots assigned in declaration order
/// (`queries: {O: QueryEntry}`, FK1 row 7).
pub(super) fn batch_req(
    id: u64,
    transactional: bool,
    queries: Vec<(u64, QueryEntry)>,
) -> BatchRequest {
    let mut map = shamir_collections::new_map();
    for (slot, entry) in queries {
        map.insert(OpSlot(slot), entry);
    }
    BatchRequest {
        id,
        name: None,
        transactional,
        isolation: None,
        visibility_wait: None,
        durability: None,
        index_visibility: None,
        queries: map,
        return_all: true,
        return_only: None,
        limits: BatchLimits::default(),
        interner_epochs: Default::default(),
        // Engine-side scope lookup matches the request scope table by repo
        // name only (FK1 §A slot); the incarnation fence is validated at the
        // shamir-db admission boundary, not here.
        scopes: vec![ScopeTable {
            repo: "main".to_string(),
            incarnation: Vec::new(),
        }],
    }
}

/// Response lookup by op slot.
pub(super) fn result(resp: &BatchResponse, slot: u64) -> &QueryResult {
    resp.results
        .get(&OpSlot(slot))
        .unwrap_or_else(|| panic!("response must carry result for op slot {slot}"))
}

/// A ForEach container's typed loop value: one sub-batch map per iteration.
pub(super) fn loop_iterations(
    res: &QueryResult,
) -> &Vec<std::collections::BTreeMap<OpSlot, QueryResult>> {
    match res.value.as_ref() {
        Some(QueryResultValue::Loop(iterations)) => iterations,
        other => panic!("for_each result must carry a typed Loop value, got {other:?}"),
    }
}

/// A SubBatch container's typed child-result map.
pub(super) fn sub_batch_map(res: &QueryResult) -> &std::collections::BTreeMap<OpSlot, QueryResult> {
    match res.value.as_ref() {
        Some(QueryResultValue::SubBatch(map)) => map,
        other => panic!("sub-batch result must carry a typed SubBatch value, got {other:?}"),
    }
}

// ── filters and field targets ──────────────────────────────────────────

/// A one-segment source `FieldTarget` for `id`.
pub(super) fn source(id: FieldId) -> FieldTarget {
    FieldTarget::Source(IdPath::new(vec![id]).unwrap())
}

/// `field == value` over a single-segment source path.
pub(super) fn f_eq(id: FieldId, value: FilterValue) -> Filter {
    Filter::Eq {
        field: source(id),
        value,
    }
}

/// `field IS NULL` — always true against the empty synthetic `when` record.
pub(super) fn f_is_null(id: FieldId) -> Filter {
    Filter::IsNull { field: source(id) }
}

/// `field IS NOT NULL` — always false against the empty synthetic `when` record.
pub(super) fn f_is_not_null(id: FieldId) -> Filter {
    Filter::IsNotNull { field: source(id) }
}

/// `$query` reference to op `op` with typed navigation steps.
pub(super) fn qref(op: u64, steps: Vec<NavStep>) -> FilterValue {
    FilterValue::query_ref_with_path(OpSlot(op), steps)
}

pub(super) fn nav_index(index: u64) -> NavStep {
    NavStep::Index(index)
}

pub(super) fn nav_field(id: FieldId) -> NavStep {
    NavStep::Field(id)
}

pub(super) fn nav_all() -> NavStep {
    NavStep::All
}

/// `$param` reference to binding slot `slot`.
pub(super) fn param(slot: u64) -> FilterValue {
    FilterValue::Param {
        slot: BindingSlot(slot),
    }
}

/// A plain read of `table` (star select, no filter).
pub(super) fn read_all(table: &str) -> ReadQuery {
    ReadQuery::new(table)
}

/// A read of `table` with a WHERE filter.
pub(super) fn read_where(table: &str, filter: Filter) -> ReadQuery {
    ReadQuery {
        r#where: Some(filter),
        ..ReadQuery::new(table)
    }
}

// ── id-keyed (id-msgpack) rows ─────────────────────────────────────────

/// A value cell in a pre-encoded record row.
#[derive(Debug, Clone)]
pub(super) enum RowVal {
    Int(i64),
    Str(String),
    Bool(bool),
    /// `$param` binding-slot reference, encoded as the FK1 row-9 executable
    /// EXT (+1) whose payload is exactly one numeric `FilterValue`.
    Param(u64),
    /// `$fn` call, same executable EXT payload rule.
    Fn(String, Vec<RowVal>),
    /// Nested document value: a recursive map with `K(F)` keys.
    Doc(Vec<(FieldId, RowVal)>),
}

/// `K(F)` — the smallest of 1/2/4/8 little-endian bytes holding `F`,
/// wrapped as a MessagePack BIN (§A storage key rule).
fn field_key_bin(id: FieldId) -> Vec<u8> {
    let raw = id.get().to_le_bytes();
    let width = if id.get() <= u8::MAX as u64 {
        1
    } else if id.get() <= u16::MAX as u64 {
        2
    } else if id.get() <= u32::MAX as u64 {
        4
    } else {
        8
    };
    raw[..width].to_vec()
}

fn row_val_to_rmpv(value: &RowVal) -> rmpv::Value {
    match value {
        RowVal::Int(n) => rmpv::Value::from(*n),
        RowVal::Str(s) => rmpv::Value::from(s.as_str()),
        RowVal::Bool(b) => rmpv::Value::from(*b),
        RowVal::Param(slot) => executable_ext(&param(*slot)),
        RowVal::Fn(name, args) => executable_ext(&FilterValue::FnCall {
            call: FnCall::complex(
                name.clone(),
                args.iter().map(row_val_to_rmpv_filter).collect(),
            ),
        }),
        RowVal::Doc(fields) => rmpv::Value::Map(
            fields
                .iter()
                .map(|(id, value)| {
                    (
                        rmpv::Value::Binary(field_key_bin(*id)),
                        row_val_to_rmpv(value),
                    )
                })
                .collect(),
        ),
    }
}

fn row_val_to_rmpv_filter(value: &RowVal) -> FilterValue {
    match value {
        RowVal::Int(n) => FilterValue::Int(*n),
        RowVal::Str(s) => FilterValue::String(s.clone()),
        RowVal::Bool(b) => FilterValue::Bool(*b),
        RowVal::Param(slot) => param(*slot),
        RowVal::Fn(name, args) => FilterValue::FnCall {
            call: FnCall::complex(
                name.clone(),
                args.iter().map(row_val_to_rmpv_filter).collect(),
            ),
        },
        RowVal::Doc(..) => {
            panic!("nested documents are data-only, never executable operands")
        }
    }
}

/// EXT +1 whose payload is exactly one numeric executable `FilterValue`
/// (FK1 §9 write-slot operand rule).
fn executable_ext(value: &FilterValue) -> rmpv::Value {
    let payload = wire_encode(value).expect("executable FilterValue must wire-encode");
    rmpv::Value::Ext(1, payload)
}

/// Encode one record row as id-keyed MessagePack bytes: a map with `K(F)`
/// BIN keys (FK1 §8 `records_idmsgpack`).
pub(super) fn row_bytes(fields: &[(FieldId, RowVal)]) -> ByteBuf {
    let mut entries = Vec::with_capacity(fields.len());
    for (id, value) in fields {
        entries.push((
            rmpv::Value::Binary(field_key_bin(*id)),
            row_val_to_rmpv(value),
        ));
    }
    let mut buf = Vec::new();
    rmpv::encode::write_value(&mut buf, &rmpv::Value::Map(entries)).expect("row value must encode");
    ByteBuf::from(buf)
}

/// Build an `InsertOp` over pre-encoded id-keyed rows (FK1 §8: the only
/// record channel — `values` is retired).
pub(super) fn insert_rows(table: &str, rows: Vec<ByteBuf>) -> InsertOp {
    let mut b = write::insert(table);
    for row in rows {
        b = b.row_idmsgpack(row);
    }
    b.build(&empty_scope())
        .expect("id-keyed rows need no dictionary lowering")
}

/// Convenience: one-row insert op from `(field, value)` cells.
pub(super) fn insert_row_op(table: &str, fields: &[(FieldId, RowVal)]) -> InsertOp {
    insert_rows(table, vec![row_bytes(fields)])
}

// ── numeric-row decode (id-keyed rows / numeric carriers) ─────────────

/// One decoded numeric row cell.
enum Cell {
    Int(i64),
    Str(String),
}

/// Look up one `K(F)`-keyed cell inside an id-keyed row (a raw `Value::Map`
/// whose keys are [`field_key_bin`] BIN field keys).
pub(super) fn map_field(row: &rmpv::Value, id: FieldId) -> Option<&rmpv::Value> {
    let rmpv::Value::Map(entries) = row else {
        return None;
    };
    let key = field_key_bin(id);
    entries
        .iter()
        .find_map(|(entry_key, value)| match entry_key {
            rmpv::Value::Binary(bytes) if bytes.as_slice() == key.as_slice() => Some(value),
            _ => None,
        })
}

/// Decode one numeric cell from a stored id-keyed row — the `IdBytes`
/// carrier a star read returns (§A `records_idmsgpack`) — addressed by the
/// fixture's `FieldId` (inverse of [`field_key_bin`]). The typed numeric
/// carriers (`Full` / `Result` `DVal` maps keyed by `FieldId`) are read
/// too, so the helper survives the producer cutover. The retired named
/// `Direct` row shape is refused: it has no numeric lookup surface.
pub(super) fn id_row_field(record: &QueryRecord, id: FieldId) -> Option<rmpv::Value> {
    let cell = match record {
        QueryRecord::IdBytes(bytes) => {
            let mut cursor = std::io::Cursor::new(bytes.as_slice());
            let row = rmpv::decode::read_value(&mut cursor).ok()?;
            match map_field(&row, id)? {
                rmpv::Value::Integer(value) => Cell::Int(value.as_i64()?),
                rmpv::Value::String(text) => Cell::Str(text.as_str()?.to_owned()),
                _ => return None,
            }
        }
        QueryRecord::Full(DVal::Map(fields), _) | QueryRecord::Result(DVal::Map(fields), _) => {
            match fields.get(&id)? {
                DVal::Int(value) => Cell::Int(*value),
                DVal::String(text) => Cell::Str(text.clone()),
                _ => return None,
            }
        }
        _ => return None,
    };
    Some(match cell {
        Cell::Int(value) => rmpv::Value::from(value),
        Cell::Str(text) => rmpv::Value::from(text.as_str()),
    })
}

/// A signed integer cell of a stored row, addressed by `FieldId`.
pub(super) fn id_row_i64(record: &QueryRecord, id: FieldId) -> Option<i64> {
    id_row_field(record, id).and_then(|value| value.as_i64())
}

/// A string cell of a stored row, addressed by `FieldId`.
pub(super) fn id_row_str(record: &QueryRecord, id: FieldId) -> Option<String> {
    id_row_field(record, id).and_then(|value| value.as_str().map(str::to_owned))
}

/// The RAW cell of a stored row at `FieldId`, with NO scalar-shape
/// restriction: a nested `Doc` map is returned as an rmpv map so callers
/// can walk deeper levels with [`map_field`] (a `$param` inside a nested
/// document is invisible to the scalar-only [`id_row_field`]).
pub(super) fn id_row_raw_cell(record: &QueryRecord, id: FieldId) -> Option<rmpv::Value> {
    match record {
        QueryRecord::IdBytes(bytes) => {
            let mut cursor = std::io::Cursor::new(bytes.as_slice());
            let row = rmpv::decode::read_value(&mut cursor).ok()?;
            map_field(&row, id).cloned()
        }
        QueryRecord::Full(DVal::Map(fields), _) | QueryRecord::Result(DVal::Map(fields), _) => {
            dval_to_rmpv(fields.get(&id)?)
        }
        _ => None,
    }
}

/// Convert a `DVal` cell into its rmpv shape (recursive, for raw nested
/// maps). Executable operands and reflective keys have no data-cell shape
/// and are refused.
fn dval_to_rmpv(value: &DVal) -> Option<rmpv::Value> {
    Some(match value {
        DVal::Null => rmpv::Value::Nil,
        DVal::Bool(flag) => rmpv::Value::Boolean(*flag),
        DVal::Int(number) => rmpv::Value::from(*number),
        DVal::Uint(number) => rmpv::Value::from(*number),
        DVal::Float(number) => rmpv::Value::from(*number),
        DVal::Binary(bytes) => rmpv::Value::Binary(bytes.clone()),
        DVal::String(text) => rmpv::Value::from(text.as_str()),
        DVal::Array(items) => {
            rmpv::Value::Array(items.iter().map(dval_to_rmpv).collect::<Option<Vec<_>>>()?)
        }
        DVal::Map(fields) => rmpv::Value::Map(
            fields
                .iter()
                .map(|(key, item)| {
                    Some((
                        rmpv::Value::Binary(field_key_bin(*key)),
                        dval_to_rmpv(item)?,
                    ))
                })
                .collect::<Option<Vec<_>>>()?,
        ),
        DVal::Executable(_) | DVal::ReflectiveKey { .. } => return None,
    })
}

// ── for_each loop bodies ───────────────────────────────────────────────

/// The `orders` field ids the loop bodies write.
pub(super) struct OrderIds {
    pub(super) user_id: FieldId,
    pub(super) note: FieldId,
    pub(super) guard: FieldId,
}

/// Intern the `orders` fields the shared loop bodies use.
pub(super) async fn order_ids(db: &DbInstance) -> OrderIds {
    let mut dict = LocalFieldDictionary::new();
    intern_ids(db, "orders", &["user_id", "note", "guard"], &mut dict).await;
    OrderIds {
        user_id: dict.field("user_id").unwrap(),
        note: dict.field("note").unwrap(),
        guard: dict.field("guard").unwrap(),
    }
}

/// [`order_ids`] for repo-scoped resolvers.
pub(super) async fn order_ids_repo(repo: &RepoInstance) -> OrderIds {
    let mut dict = LocalFieldDictionary::new();
    intern_ids_repo(repo, "orders", &["user_id", "note", "guard"], &mut dict).await;
    OrderIds {
        user_id: dict.field("user_id").unwrap(),
        note: dict.field("note").unwrap(),
        guard: dict.field("guard").unwrap(),
    }
}

/// The `users` field ids the multi-table loop body writes.
pub(super) struct UserIds {
    pub(super) uid: FieldId,
    pub(super) name: FieldId,
}

pub(super) async fn user_ids(db: &DbInstance) -> UserIds {
    let mut dict = LocalFieldDictionary::new();
    intern_ids(db, "users", &["uid", "name"], &mut dict).await;
    UserIds {
        uid: dict.field("uid").unwrap(),
        name: dict.field("name").unwrap(),
    }
}

/// [`user_ids`] for repo-scoped resolvers.
pub(super) async fn user_ids_repo(repo: &RepoInstance) -> UserIds {
    let mut dict = LocalFieldDictionary::new();
    intern_ids_repo(repo, "users", &["uid", "name"], &mut dict).await;
    UserIds {
        uid: dict.field("uid").unwrap(),
        name: dict.field("name").unwrap(),
    }
}

/// Build a `for_each` op: `over` evaluated in the parent scope, the loop
/// element bound under binding slot 0 in the child (FK1 row 7:
/// `ForEachOp.bind_row: B`).
pub(super) fn for_each_op(over: FilterValue, body: BatchRequest) -> ForEachOp {
    ForEachOp {
        over,
        bind_row: BindingSlot(0),
        batch: body,
    }
}

/// Wrap a `for_each` op as a non-transactional single-op batch request.
pub(super) fn wrap_for_each(fe: ForEachOp) -> BatchRequest {
    batch_req(1, false, vec![(0, entry(BatchOp::ForEach(fe)))])
}

/// Build a `for_each` loop body that inserts one order row per iteration,
/// with `user_id` sourced from the bound row element (`$param` slot 0).
pub(super) fn insert_order_body(ids: &OrderIds) -> BatchRequest {
    let op = insert_row_op(
        "orders",
        &[
            (ids.user_id, RowVal::Param(0)),
            (ids.note, RowVal::Str("fe".to_string())),
        ],
    );
    batch_req(100, false, vec![(0, entry(BatchOp::Insert(op)))])
}

/// Build a `for_each` loop body like [`insert_order_body`], but with an
/// EXTRA `guard` field computed via `$fn: math/mod(1, $param 0)`.
/// `math/mod` returns `Err(ScalarError::new("div_by_zero"))` when its
/// divisor argument is zero — `resolve_filter_query`'s `FnCall` arm
/// collapses any scalar error to `None`, and `resolve_write_value`'s
/// marker resolution turns that `None` into a hard
/// `WriteValueError::MalformedMarker`, which surfaces as a genuine `Err`
/// out of the Insert dispatch — NOT a silent skip.
///
/// This gives a PURE function of the current iteration's own bound value
/// (no cross-iteration state observation needed): a bind value of `0`
/// makes THIS iteration's own insert fail, independent of what any other
/// iteration did.
pub(super) fn insert_order_body_with_div_guard(ids: &OrderIds) -> BatchRequest {
    let op = insert_row_op(
        "orders",
        &[
            (ids.user_id, RowVal::Param(0)),
            (ids.note, RowVal::Str("fe".to_string())),
            (
                ids.guard,
                RowVal::Fn(
                    "math/mod".to_string(),
                    vec![RowVal::Int(1), RowVal::Param(0)],
                ),
            ),
        ],
    );
    batch_req(101, false, vec![(0, entry(BatchOp::Insert(op)))])
}

/// Build a `for_each` body with TWO Insert ops touching TWO different
/// tables (`orders` and `users`) — both bound to the SAME `$param`
/// (binding slot 0). Used to prove multi-query body correctness and to
/// give resolve-count proofs two distinct tables to count.
pub(super) fn insert_order_and_user_body(orders: &OrderIds, users: &UserIds) -> BatchRequest {
    let ins_order = insert_row_op(
        "orders",
        &[
            (orders.user_id, RowVal::Param(0)),
            (orders.note, RowVal::Str("fe".to_string())),
        ],
    );
    let ins_user = insert_row_op(
        "users",
        &[
            (users.uid, RowVal::Param(0)),
            (users.name, RowVal::Str("fe_user".to_string())),
        ],
    );
    batch_req(
        103,
        false,
        vec![
            (0, entry(BatchOp::Insert(ins_order))),
            (1, entry(BatchOp::Insert(ins_user))),
        ],
    )
}

/// A no-bind `SubBatchOp` entry over `body`.
pub(super) fn sub_batch_entry(body: BatchRequest) -> QueryEntry {
    entry(BatchOp::Batch(SubBatchOp {
        batch: body,
        bind: shamir_collections::new_map(),
    }))
}
