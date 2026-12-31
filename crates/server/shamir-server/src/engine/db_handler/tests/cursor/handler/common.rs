//! Shared fixtures for the cursor handler tests: sessions, handler
//! builder, wire-request constructors, row/score seeding helpers and the
//! pinned-mode peek helper.

use std::rc::Rc;
use std::sync::Arc;

use shamir_connect::common::time::UnixNanos;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::dispatch::RequestHandler;
use shamir_connect::server::session::{Session, SessionPermissions};

use shamir_db::access::{principal64, Actor};
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::ShamirDb;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl::chmod;
use shamir_query_builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_query_builder::doc;
use shamir_query_builder::write::insert;
use shamir_query_builder::Query;
use shamir_query_types::admin::ResourceRef;
use shamir_query_types::read::{FieldId, OutputSlot, QueryRecord, ReadQuery, ScopeTable};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::{CursorId, DbRequest, DbResponse};
use shamir_query_types::write::DVal;

use crate::cursor_registry::PaginationMode;
use crate::db_handler::config::CursorLimitsCap;
use crate::db_handler::handler::ShamirDbHandler;
use crate::version::CURRENT_QUERY_LANG_VERSION;

pub(super) const ALICE_SID: [u8; 32] = [0xAA; 32];
pub(super) const BOB_SID: [u8; 32] = [0xBB; 32];

/// The live dictionary resolver and scope fence for `app`/`main`, built the
/// public way (`shamir-db/tests/rename_repo_e2e/scope_util.rs`): touch the
/// fixture fields in the repo interner and mint the write-admission
/// dictionary incarnation. Without the fence the engine refuses the batch
/// with `unknown_repo_scope`.
pub(super) async fn repo_scope(
    shamir: &ShamirDb,
    fields: &[&str],
) -> (Rc<dyn FieldResolver>, ScopeTable) {
    let db = shamir.get_db("app").expect("db exists");
    let repo = db.get_repo("main").expect("repo exists");
    let permit = repo.write_domain().admit().await.expect("write admission");
    let fence = repo
        .dictionary_incarnation_admitted(&permit)
        .await
        .expect("dictionary fence");
    let mgr = repo.repo_interner().await.expect("repo interner");
    let interner = mgr.get().await.expect("interner");
    let mut dict = LocalFieldDictionary::new();
    for field in fields {
        let key = interner
            .touch_ind(field)
            .unwrap_or_else(|e| panic!("interner touch {field:?}: {e}"))
            .into_key();
        let id = FieldId::new(key.id()).expect("interner issued a zero id");
        dict.touch(field, id).expect("dictionary touch failed");
    }
    let scope = ScopeTable {
        repo: "main".to_string(),
        incarnation: fence.incarnation.to_vec(),
    };
    (Rc::new(dict), scope)
}

/// Build a ReadQuery over `app.main.items` ordered by the given textual
/// fields, all lowered through the repo's live dictionary (field-ID wire).
pub(super) async fn ordered_query(handler: &ShamirDbHandler, fields: &[&str]) -> ReadQuery {
    let (resolver, _scope) = repo_scope(handler.db(), fields).await;
    let mut query = Query::with_repo("main", "items").with_scope(resolver);
    for field in fields {
        query = query.order_by_asc(*field);
    }
    query.build().expect("build query")
}

/// Build a ReadQuery over `app.main.items` ordered DESCENDING by `field`,
/// lowered through the repo's live dictionary (field-ID wire).
pub(super) async fn ordered_query_desc(handler: &ShamirDbHandler, field: &str) -> ReadQuery {
    let (resolver, _scope) = repo_scope(handler.db(), &[field]).await;
    Query::with_repo("main", "items")
        .with_scope(resolver)
        .order_by_desc(field)
        .build()
        .expect("build query")
}

/// `Session::new` does not take `session_id` as a constructor argument (it
/// always zero-inits that field; the 6th arg is `channel_binding_at_auth`,
/// a DIFFERENT field) — real sessions get theirs assigned post-construction
/// by the resume/auth path (see `Session::new_authenticated`/`resume` in
/// `shamir-connect`). Tests that need two DISTINCT sessions (for the
/// cross-session ownership / per-session-cap tests below) must set
/// `session_id` explicitly on the public field, or every fixture session
/// collapses to the same all-zero id.
pub(super) fn alice_session() -> Session {
    let mut s = Session::new(
        [0xAB; 16],
        "alice".into(),
        SessionPermissions::from_roles(vec!["read_write".into()]),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0u8; 32],
        UnixNanos::now().as_u64(),
    );
    s.session_id = ALICE_SID;
    s
}

pub(super) fn other_session() -> Session {
    let mut s = Session::new(
        [0xCD; 16],
        "bob".into(),
        SessionPermissions::from_roles(vec!["read_write".into()]),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0u8; 32],
        UnixNanos::now().as_u64(),
    );
    s.session_id = BOB_SID;
    s
}

/// Build a handler over an in-memory `ShamirDb` with `app.main.items`,
/// owned by alice (mirrors `node_mode_tests::build_handler`), with
/// `n` rows pre-inserted (`{ id: "kNN", v: NN }`).
pub(super) async fn build_handler_with_rows(
    n: usize,
    cursor_limits: CursorLimitsCap,
) -> ShamirDbHandler {
    let shamir = ShamirDb::init_memory().await.expect("init shamir");
    let owner = Actor::User(principal64([0xAB; 16]));
    shamir
        .create_db_as("app", owner.clone())
        .await
        .expect("create_db");
    let cfg =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("items"));
    shamir
        .add_repo_as("app", cfg, owner.clone())
        .await
        .expect("add repo");

    if n > 0 {
        let (resolver, scope) = repo_scope(&shamir, &["id", "v"]).await;
        // BatchLimits caps an execution at 50 queries; seed in bounded batches
        // so larger fixtures exercise cursor behavior, not batch admission.
        for start in (0..n).step_by(50) {
            let mut b = Batch::new();
            b.scopes([scope.clone()]);
            for i in start..(start + 50).min(n) {
                let op = insert("items")
                    .row(doc! { "id" => format!("k{i:03}"), "v" => i as i64 })
                    .build(resolver.as_ref())
                    .expect("insert builder");
                b.insert(format!("i{i}"), op);
            }
            let batch = b.build();
            shamir
                .execute_as(owner.clone(), "app", &batch)
                .await
                .expect("seed rows");
        }
    }

    ShamirDbHandler::new(Arc::new(shamir)).with_cursor_limits(cursor_limits)
}

pub(super) async fn send(
    handler: &ShamirDbHandler,
    session: &Session,
    req: DbRequest,
) -> DbResponse {
    let bytes = wire_encode(&req).expect("encode request");
    let conn = ConnectionServices::without_push(0);
    let resp_bytes = handler
        .handle(session, &bytes, &conn)
        .await
        .expect("handle must not error at the protocol level");
    wire_decode(&resp_bytes).expect("decode response")
}

pub(super) async fn cursor_scopes(handler: &ShamirDbHandler, query: &ReadQuery) -> Vec<ScopeTable> {
    let repo = query.from.repo.clone();
    let shamir = handler.db();
    let Some(db) = shamir.get_db("app") else {
        return Vec::new();
    };
    let Some(repo_instance) = db.get_repo(&repo) else {
        // Foreign/absent repo: an empty fence keeps the request a typed
        // server-side refusal (exactly what the quarantine tests assert).
        return Vec::new();
    };
    let Ok(permit) = repo_instance.write_domain().admit().await else {
        return Vec::new();
    };
    let Ok(fence) = repo_instance.dictionary_incarnation_admitted(&permit).await else {
        return Vec::new();
    };
    vec![ScopeTable {
        repo,
        incarnation: fence.incarnation.to_vec(),
    }]
}

pub(super) async fn create_cursor_req(
    handler: &ShamirDbHandler,
    query: ReadQuery,
    page_size: u32,
) -> DbRequest {
    let scopes = cursor_scopes(handler, &query).await;
    DbRequest::CreateCursor {
        scopes,
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "app".to_string(),
        query,
        page_size,
    }
}

/// Explicit per-call `page_size` override (the pre-CR-B3 always-present
/// shape) — wraps `Some(page_size)` so the many existing call sites below
/// don't need to change.
pub(super) fn fetch_next_req(cursor_id: CursorId, page_size: u32) -> DbRequest {
    DbRequest::FetchNext {
        cursor_id,
        page_size: Some(page_size),
    }
}

/// CR-B3 (#769): `FetchNext` that OMITS `page_size` — server falls back to
/// the cursor's stored `CreateCursor`-time default.
pub(super) fn fetch_next_default_req(cursor_id: CursorId) -> DbRequest {
    DbRequest::FetchNext {
        cursor_id,
        page_size: None,
    }
}

/// Open `app.main.items` to `mode` at all three ancestor levels (database,
/// store, table) — `authorize_access`'s ancestor-walk requires `Execute` on
/// EVERY ancestor, not just the target, so a non-owner needs all three
/// chmod'd (mirrors `permission_e2e/main.rs`'s
/// `permission_open_default_allows_any_user` "chmod db + repo + table to
/// OPEN" sequence).
pub(super) async fn open_app_main_items(handler: &ShamirDbHandler, mode: u16) {
    let mut batch = Batch::new();
    batch.chmod(
        "db",
        chmod(
            ResourceRef::Database {
                database: "app".into(),
            },
            mode,
        )
        .hmac("direct-db-test")
        .build()
        .expect("build chmod"),
    );
    batch.chmod(
        "store",
        chmod(
            ResourceRef::Store {
                store: ["app".into(), "main".into()],
            },
            mode,
        )
        .hmac("direct-db-test")
        .build()
        .expect("build chmod"),
    );
    batch.chmod(
        "table",
        chmod(
            ResourceRef::Table {
                table: ["app".into(), "main".into(), "items".into()],
            },
            mode,
        )
        .hmac("direct-db-test")
        .build()
        .expect("build chmod"),
    );
    handler
        .db()
        .execute_as(Actor::System, "app", &batch.build())
        .await
        .expect("admin chmod must succeed");
}

// ---------------------------------------------------------------------------
// Happy path: CreateCursor -> FetchNext (repeatable, multiple pages) ->
// CancelCursor, has_more transitions true -> false, post-exhaustion fetch
// is a clean error (not a panic).
// ---------------------------------------------------------------------------

/// F-1 (#792): register a `SchemaValidator` declaring `field` as `ty`
/// (`required`), and bind it to `db_name.repo_name.table_name` — the minimal
/// setup that makes `order_by_column_is_schema_typed_scalar` prove a column
/// homogeneous so a cursor over it can reach `PaginationMode::Keyset` at all.
/// F-17 (#810) additionally requires the matched rule's `keyset_safe` proof
/// to be `true`; this helper is called BEFORE any row is seeded, so the
/// `FieldRule` below is constructed with `keyset_safe: true` directly
/// (mirroring what `stamp_keyset_safe` would compute at bind time on a
/// genuinely empty table), keeping every existing Keyset-mode test path
/// unchanged.
///
/// Registers the `SchemaValidator` DIRECTLY into the live `ValidatorRegistry`
/// (`db.validators().register(...)`) rather than via `ShamirDb::
/// register_native_validator` — that facade wraps the validator in a
/// `NativeRecordValidator` closure (see `crates/engine/shamir-db/tests/
/// declarative_schema_e2e.rs`'s `register_and_bind_schema`), which would lose
/// the concrete `SchemaValidator` type this task's new
/// `RecordValidator::as_schema_rules` downcast hook needs to see. Registering
/// the compiled `SchemaValidator` directly (mirroring `ValidatorRegistry::
/// register`'s own doc comment: "Look up a compiled validator by id") skips
/// only the catalogue-row persistence step, which none of these in-memory,
/// single-process tests need.
pub(super) async fn bind_schema(
    db: &ShamirDb,
    db_name: &str,
    repo_name: &str,
    table_name: &str,
    field: &str,
    ty: shamir_db::engine::validator::schema::TypeTag,
) {
    use shamir_db::engine::validator::schema::{Constraints, FieldRule, SchemaValidator};
    use shamir_db::engine::validator::WriteOp;
    use shamir_query_types::read::{FieldId, IdPath};
    use shamir_types::types::record_id::RecordId;

    // The rule path is an IdPath over repo-published field ids: touch the
    // field in the repo interner (the public fixture path, see `repo_scope`
    // above).
    let repo_instance = db
        .get_db(db_name)
        .unwrap_or_else(|| panic!("bind_schema db {db_name} not found"))
        .get_repo(repo_name)
        .unwrap_or_else(|| panic!("bind_schema repo {repo_name} not found"));
    let mgr = repo_instance
        .repo_interner()
        .await
        .expect("bind_schema repo interner");
    let interner = mgr.get().await.expect("bind_schema interner");
    let key = interner
        .touch_ind(field)
        .expect("bind_schema interner touch")
        .into_key();
    let field_id = FieldId::new(key.id()).expect("bind_schema issued a zero id");
    let path =
        IdPath::new(vec![field_id]).expect("bind_schema single-segment path must be nonempty");

    let field_rule = FieldRule {
        path,
        ty,
        constraints: Constraints {
            required: true,
            ..Constraints::default()
        },
        // F-17 (#810): schema bound BEFORE rows are seeded — the table is
        // empty, so the column IS provably homogeneous by construction.
        keyset_safe: true,
    };
    let schema = SchemaValidator::new(vec![field_rule]);
    let id = RecordId::new();
    db.validators()
        .register(id, format!("{table_name}_{field}_schema"), Arc::new(schema))
        .expect("register schema validator");
    db.bind_validator(
        db_name,
        repo_name,
        table_name,
        &format!("{table_name}_{field}_schema"),
        vec![WriteOp::Insert, WriteOp::Update, WriteOp::Upsert],
        1000,
    )
    .await
    .expect("bind schema validator");
}

/// Build a handler over an in-memory `ShamirDb` with `app.main.items`, owned
/// by alice, seeded with one row per entry in `scores`: `{ seq: i, score:
/// scores[i] }`. `seq` is a strictly-increasing insertion-order tiebreaker
/// field distinct from `score`, letting tests identify every row uniquely
/// even when many rows share the same `score`.
///
/// F-1 (#792): binds a schema declaring `score: Int, required` so these
/// tests keep exercising genuine `PaginationMode::Keyset` mechanics (tie-run
/// bookmarks, CR-D1's ceiling fallback, etc.) — every caller of this helper
/// predates the schema-typed-scalar gate and its whole point is Keyset-mode
/// coverage, not the schemaless-conservative-default this task adds (that
/// default has its own dedicated tests, see `order_by_column_is_schema_typed_
/// scalar`'s regression tests below). F-17 (#810): `bind_schema` stamps
/// `keyset_safe: true` (table is empty at this point), so the gate still
/// passes and Keyset mode is reached exactly as before.
pub(super) async fn build_handler_with_scores(
    scores: &[i64],
    cursor_limits: CursorLimitsCap,
) -> ShamirDbHandler {
    let shamir = ShamirDb::init_memory().await.expect("init shamir");
    let owner = Actor::User(principal64([0xAB; 16]));
    shamir
        .create_db_as("app", owner.clone())
        .await
        .expect("create_db");
    let cfg =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("items"));
    shamir
        .add_repo_as("app", cfg, owner.clone())
        .await
        .expect("add repo");
    bind_schema(
        &shamir,
        "app",
        "main",
        "items",
        "score",
        shamir_db::engine::validator::schema::TypeTag::Int,
    )
    .await;

    if !scores.is_empty() {
        let (resolver, scope) = repo_scope(&shamir, &["seq", "score"]).await;
        let mut b = Batch::new();
        b.scopes([scope]);
        for (i, score) in scores.iter().enumerate() {
            let op = insert("items")
                .row(doc! { "seq" => i as i64, "score" => *score })
                .build(resolver.as_ref())
                .expect("insert builder");
            b.insert(format!("i{i}"), op);
        }
        let batch = b.build();
        shamir
            .execute_as(owner, "app", &batch)
            .await
            .expect("seed rows");
    }

    ShamirDbHandler::new(Arc::new(shamir)).with_cursor_limits(cursor_limits)
}

/// Drain a cursor (already created, first page already consumed by the
/// caller) via repeated `FetchNext(page_size)` calls until `has_more ==
/// `drain_seqs` resolves `seq` through the live repo dictionary and reads
/// each row's ID-keyed body.
pub(super) async fn drain_seqs(
    handler: &ShamirDbHandler,
    session: &Session,
    cursor_id: CursorId,
    page_size: u32,
    out: &mut Vec<i64>,
) {
    let seq = field_ids(handler, &["seq"]).await.remove(0);
    loop {
        let resp = send(handler, session, fetch_next_req(cursor_id, page_size)).await;
        match resp {
            DbResponse::CursorPage { page, has_more, .. } => {
                for r in &page.records {
                    out.push(record_i64(r, seq).expect("every row must carry a seq field"));
                }
                if !has_more {
                    break;
                }
            }
            other => panic!("expected CursorPage while draining, got {other:?}"),
        }
    }
}

/// Resolve fixture field spellings to their live FieldIds through the repo
/// dictionary (same public touch path as `repo_scope`).
pub(super) async fn field_ids(handler: &ShamirDbHandler, fields: &[&str]) -> Vec<FieldId> {
    let (resolver, _scope) = repo_scope(handler.db(), fields).await;
    fields
        .iter()
        .map(|f| resolver.field(f).expect("field must be in dictionary"))
        .collect()
}

/// The `DVal` body of a handler-produced row (tag 22/23/24 envelopes).
fn record_body(record: &QueryRecord) -> Option<&DVal> {
    match record {
        QueryRecord::Full(value, _) | QueryRecord::Result(value, _) => Some(value),
        _ => None,
    }
}

/// Read an i64 field from a handler-produced row by FieldId. Rows are
/// ID-keyed `DVal` maps now; the name-keyed `get_value_*` accessors only
/// see `Direct`/`Inserted` rows and correctly return `None` here.
pub(super) fn record_i64(record: &QueryRecord, field: FieldId) -> Option<i64> {
    match record_body(record)? {
        DVal::Map(map) => match map.get(&field) {
            Some(DVal::Int(v)) => Some(*v),
            _ => None,
        },
        _ => None,
    }
}

/// Read a projected output-slot value from a `Projection` row (slots are
/// item ordinals, field-id wire §6).
pub(super) fn record_slot(record: &QueryRecord, slot: OutputSlot) -> Option<&DVal> {
    match record {
        QueryRecord::Projection(map, _) => map.get(&slot),
        _ => None,
    }
}

/// Read a projected output-slot string (owned).
pub(super) fn slot_str(record: &QueryRecord, slot: u64) -> Option<String> {
    match record_slot(record, OutputSlot(slot))? {
        DVal::String(s) => Some(s.clone()),
        _ => None,
    }
}

/// Read a projected output-slot integer.
pub(super) fn slot_i64(record: &QueryRecord, slot: u64) -> Option<i64> {
    match record_slot(record, OutputSlot(slot))? {
        DVal::Int(v) => Some(*v),
        _ => None,
    }
}

/// Peek a live cursor's pinned `PaginationMode` directly off the registry --
/// the test-visible signal the brief asks for (mirrors
/// `keyset_pagination_mode_pinned_at_creation_stays_stable`'s doc comment,
/// which notes no wire-visible field exposes this, so tests must reach
/// in-process). `Cursor::state()` is a `pub` `tokio::sync::Mutex`, and
/// nothing else is concurrently touching this cursor mid-assertion in these
/// single-threaded-per-cursor tests, so a non-blocking `try_lock` is safe
/// and avoids making this helper `async` for no reason.
pub(super) fn pinned_mode(
    handler: &ShamirDbHandler,
    cursor_id: CursorId,
    sid: &[u8; 32],
) -> PaginationMode {
    let cursor = handler
        .cursor_registry
        .get_owned(cursor_id.0, sid)
        .expect("cursor must still be registered");
    let mode = cursor.state().try_lock().expect("uncontended in test").mode;
    mode
}
