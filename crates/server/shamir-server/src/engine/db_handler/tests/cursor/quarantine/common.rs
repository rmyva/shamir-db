//! Shared fixtures for the quarantine test group: sessions, handlers,
//! scope fences, wire senders and refusal assertions. Items are
//! `pub(super)`; `mod.rs` is a manifest only.

//! S5c-X PR8b — cursor reads (`CreateCursor`/`FetchNext`) are gated behind
//! the `resync_required` read-quarantine: a cursor must not be created over
//! a quarantined repo, a cursor created BEFORE the quarantine must fail
//! closed on the next fetch, and healthy / non-replicated repos are
//! unaffected. Fixture mirrors `cursor_handler_tests.rs` (its helpers are
//! module-private, so the minimal setup is duplicated here re-export-free).

use std::sync::Arc;
use std::time::Duration;

use shamir_connect::common::time::UnixNanos;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::dispatch::RequestHandler;
use shamir_connect::server::session::{Session, SessionPermissions};

use shamir_db::access::{principal64, Actor};
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::ShamirDb;

use std::rc::Rc;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl::{repl_scope, replication_profile, subscription};
use shamir_query_builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_query_builder::doc;
use shamir_query_builder::query::Query;
use shamir_query_builder::wire::admin::get_record;
use shamir_query_builder::write::{insert, Insert};
use shamir_query_types::admin::{ReplDirection, ReplMode, ResourceRef};
use shamir_query_types::read::{FieldId, OpSlot, QueryRecord, ReadQuery, ScopeTable};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::{CursorId, DbRequest, DbResponse};

use shamir_types::types::record_id::RecordId;

use crate::byte_budget::ByteBudget;
use crate::db_handler::config::{CursorLimitsCap, QueryLimitsCap};
use crate::db_handler::declare_live_scopes;
use crate::db_handler::handler::ShamirDbHandler;
use crate::version::CURRENT_QUERY_LANG_VERSION;
use std::future::Future;
use std::pin::Pin;

pub(super) const ALICE_SID: [u8; 32] = [0xAA; 32];
pub(super) const BOB_SID: [u8; 32] = [0xBB; 32];
/// Generous per-call bound (hang detector; slow Windows runner).
pub(super) const CALL_TIMEOUT: Duration = Duration::from_secs(120);
/// The never-created table name used as the absent case in every pair.
pub(super) const ABSENT_TABLE: &str = "absent_items";

/// Resolver + wire scope fence for one `app` repo, built the public way
/// (see `handler/common.rs::repo_scope`): touch the fields in the repo
/// interner and mint the write-admission dictionary incarnation. Ops built
/// with the resolver must run in a batch carrying the scope.
pub(super) async fn repo_scope_named(
    shamir: &ShamirDb,
    repo: &str,
    fields: &[&str],
) -> (Rc<dyn FieldResolver>, ScopeTable) {
    let db = shamir.get_db("app").expect("db exists");
    let instance = db
        .get_repo(repo)
        .unwrap_or_else(|| panic!("repo {repo} exists"));
    let permit = instance
        .write_domain()
        .admit()
        .await
        .expect("write admission");
    let fence = instance
        .dictionary_incarnation_admitted(&permit)
        .await
        .expect("dictionary fence");
    let mgr = instance.repo_interner().await.expect("repo interner");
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
    (
        Rc::new(dict),
        ScopeTable {
            repo: repo.to_string(),
            incarnation: fence.incarnation.to_vec(),
        },
    )
}

/// The 16-byte dictionary-incarnation fence for `app.main` (see
/// `repo_scope_named`). Zero bytes when the repo is absent — a typed
/// refusal fires before scope validation there, so the value is immaterial.
pub(super) async fn main_inc(handler: &ShamirDbHandler) -> [u8; 16] {
    let Some(db) = handler.db().get_db("app") else {
        return [0u8; 16];
    };
    let Some(instance) = db.get_repo("main") else {
        return [0u8; 16];
    };
    let Ok(permit) = instance.write_domain().admit().await else {
        return [0u8; 16];
    };
    let Ok(fence) = instance.dictionary_incarnation_admitted(&permit).await else {
        return [0u8; 16];
    };
    let mut out = [0u8; 16];
    out.copy_from_slice(&fence.incarnation[..16]);
    out
}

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

// ---------------------------------------------------------------------------
// READ-refusal uniformity across the `GetRecord`, batch-read and cursor-create
// paths (moved here verbatim from the former `read_refusal_uniformity_tests`
// module, which the layout folder limit no longer allows as its own file).
// The natural sibling `get_record_tests.rs` is already at the 1000-line file
// limit, so the block lives in this folder's other refusal-gating module.
// ---------------------------------------------------------------------------

// An actor that cannot READ a table must not be able to tell whether that
// table EXISTS.
//
// Before this rule, the table ACL was consulted on the raw NAME: a closed
// table answered `access_denied`, while an absent name passed the
// (default-open) table check and was then refused for absence — `query` on
// the batch path, `not_found`-ish legacy codes on the cursor path. That
// difference is an existence oracle.
//
// Each test below asks the SAME actor the SAME question twice — once about
// an existing table it may not read, once about an absent name — and
// asserts the two wire codes are EQUAL (and equal to `unknown_table`). The
// equality is the invariant; the literal pins which code the invariant
// resolved to.
//
// Fixture mirrors `get_record_tests.rs` (in-memory `ShamirDb`, owner alice,
// repo `main` with table `items`, one seeded row; requests built through
// `shamir_query_builder` and dispatched through the real handler; every
// await is bounded by a 120 s timeout because the Windows CI runner may be
// up to 10x slower). No temp dirs and no sleeps: the repository is purely
// in-memory and lives for the whole test.

/// Unrelated non-owner, non-superuser actor.
pub(super) fn bob_session() -> Session {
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

/// Handler over an in-memory `ShamirDb` with `app/{main,side,other}.items`,
/// owned by alice. `main` gets the quarantine in the tests below; `side`
/// carries an ACTIVE (never quarantined) subscription; `other` has no
/// replication at all.
pub(super) async fn build_handler() -> ShamirDbHandler {
    let shamir = ShamirDb::init_memory().await.expect("init shamir");
    let owner = Actor::User(principal64([0xAB; 16]));
    shamir
        .create_db_as("app", owner.clone())
        .await
        .expect("create_db");
    for repo in ["main", "side", "other"] {
        let cfg =
            RepoConfig::new(repo, BoxRepoFactory::in_memory()).add_table(TableConfig::new("items"));
        shamir
            .add_repo_as("app", cfg, owner.clone())
            .await
            .expect("add repo");
    }

    // Seed three rows into each repo's `items` (page_size-1 cursors need a
    // non-empty FIRST page with `has_more == true` — production never
    // registers a cursor whose first page has no more rows — plus rows left
    // for the follow-up FetchNext in tests (b) and (c)).
    let mut b = Batch::new();
    b.id(1);
    let mut scopes = Vec::new();
    for repo in ["main", "side", "other"] {
        let (resolver, scope) = repo_scope_named(&shamir, repo, &["id", "v"]).await;
        scopes.push(scope);
        for (k, v) in [("k000", 0i64), ("k001", 1i64), ("k002", 2i64)] {
            b.insert(
                format!("i_{repo}_{k}"),
                Insert::with_repo(repo, "items")
                    .row(doc! { "id" => k, "v" => v })
                    .build(resolver.as_ref())
                    .expect("build insert"),
            );
        }
    }
    b.scopes(scopes);
    shamir
        .execute_as(owner, "app", &b.build())
        .await
        .expect("seed rows");

    ShamirDbHandler::new(Arc::new(shamir)).with_cursor_limits(CursorLimitsCap::UNLIMITED)
}

/// Create a Pull profile + ACTIVE subscription covering `repo`, then flip it
/// to `resync_required` through the real persisted path
/// (`ShamirDb::mark_subscription_resync_required`, `pub` on ShamirDb — same
/// entry point shamir-db's own `quarantine_reads_tests.rs` uses). The refresh
/// hook rebuilds the read-quarantine cache automatically.
pub(super) async fn quarantine(handler: &ShamirDbHandler, sub: &str, profile: &str, repo: &str) {
    let mut b = Batch::new();
    b.id(2);
    b.op(
        "profile",
        replication_profile(profile).stream(
            repl_scope("app").repo(repo).build(),
            ReplDirection::Pull,
            ReplMode::ReadOnly,
        ),
    );
    b.op("sub", subscription(sub, "tcp://peer:9000", "pub", profile));
    handler
        .db()
        .execute_as(Actor::System, "app", &b.build())
        .await
        .expect("admin replication batch must succeed");
    handler
        .db()
        .mark_subscription_resync_required(sub, 7, 3)
        .await
        .expect("mark resync_required must succeed");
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

/// Send a wire request through the REAL `RequestHandler::handle`, bounded by
/// `CALL_TIMEOUT`. This module's bare `send` carries no hang detector, so the
/// merged tests keep their own bounded variant instead of silently losing
/// the 120 s bound.
pub(super) async fn send_with_call_timeout(
    handler: &ShamirDbHandler,
    session: &Session,
    req: DbRequest,
) -> DbResponse {
    let bytes = wire_encode(&req).expect("encode request");
    let conn = ConnectionServices::without_push(0);
    let resp_bytes = tokio::time::timeout(
        CALL_TIMEOUT,
        Box::pin(handler.handle(session, &bytes, &conn)),
    )
    .await
    .expect("handle must complete within the 120s bound")
    .expect("handle must not error at the protocol level");
    wire_decode(&resp_bytes).expect("decode response")
}

/// Build the CreateCursor request with the target repo's live dictionary
/// fence (public fixture path, mirrors `handler/common.rs::cursor_scopes`).
/// An absent repo keeps the empty table: the typed refusal fires before
/// scope validation there.
pub(super) async fn create_cursor_req(
    handler: &ShamirDbHandler,
    query: ReadQuery,
    page_size: u32,
) -> DbRequest {
    let repo = query.from.repo.clone();
    let scopes = match handler.db().get_db("app").and_then(|db| db.get_repo(&repo)) {
        Some(instance) => {
            let permit = instance
                .write_domain()
                .admit()
                .await
                .expect("write admission");
            let fence = instance
                .dictionary_incarnation_admitted(&permit)
                .await
                .expect("dictionary fence");
            vec![ScopeTable {
                repo,
                incarnation: fence.incarnation.to_vec(),
            }]
        }
        None => Vec::new(),
    };
    DbRequest::CreateCursor {
        scopes,
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "app".to_string(),
        query,
        page_size,
    }
}

pub(super) fn fetch_next_req(cursor_id: CursorId, page_size: u32) -> DbRequest {
    DbRequest::FetchNext {
        cursor_id,
        page_size: Some(page_size),
    }
}

pub(super) fn expect_resync_required(resp: DbResponse, context: &str) {
    match resp {
        DbResponse::Error { fault } => {
            let (code, _message) = crate::db_handler::db_fault_parts(&fault);
            assert_eq!(code, "resync_required", "{context}")
        }
        other => panic!("{context}: expected resync_required error, got {other:?}"),
    }
}

pub(super) fn expect_first_page(resp: DbResponse) -> CursorId {
    match resp {
        DbResponse::CursorPage {
            cursor_id,
            page,
            has_more,
        } => {
            assert!(!page.records.is_empty(), "first page must have rows");
            assert!(has_more, "first page must have more rows pending");
            cursor_id
        }
        other => panic!("expected CursorPage, got {other:?}"),
    }
}

/// Handler over an in-memory `ShamirDb` with `app.main.items` owned by alice
/// (principal `[0xAB; 16]`), plus one seeded row. `items` therefore EXISTS
/// and is closed to bob until a test opens the ancestors.
///
/// Distinct from this module's `build_handler` (which builds three repos with
/// three rows each): the owner control below asserts EXACTLY one row comes
/// back, so the uniformity fixture keeps its own single-row seeding.
pub(super) async fn build_uniformity_handler() -> ShamirDbHandler {
    let shamir = tokio::time::timeout(CALL_TIMEOUT, ShamirDb::init_memory())
        .await
        .expect("init must complete within the 120s bound")
        .expect("init shamir");
    let owner = Actor::User(principal64([0xAB; 16]));
    tokio::time::timeout(CALL_TIMEOUT, shamir.create_db_as("app", owner.clone()))
        .await
        .expect("create_db must complete within the 120s bound")
        .expect("create_db");
    let cfg =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("items"));
    tokio::time::timeout(CALL_TIMEOUT, shamir.add_repo_as("app", cfg, owner.clone()))
        .await
        .expect("add repo must complete within the 120s bound")
        .expect("add repo");

    let (resolver, scope) = repo_scope_named(&shamir, "main", &["id", "v"]).await;
    let handler = ShamirDbHandler::new(Arc::new(shamir))
        .with_cursor_limits(CursorLimitsCap::UNLIMITED)
        .with_query_limits(QueryLimitsCap::UNLIMITED);
    let mut b = Batch::new();
    b.id(1);
    b.scopes([scope]);
    b.insert(
        "seed",
        insert("items")
            .row(doc! { "id" => "k000", "v" => 0_i64 })
            .build(resolver.as_ref())
            .expect("build insert"),
    );
    tokio::time::timeout(
        CALL_TIMEOUT,
        handler.db().execute_as(owner, "app", &b.build()),
    )
    .await
    .expect("engine insert must complete within the 120s bound")
    .expect("engine insert must succeed");
    handler
}

/// Open ONLY the database and store ancestors to `mode`, leaving `items` at
/// its enforced 0o700 default — the "Database-read
/// but Table-read-denied" ACL state (mirrors
/// `get_record_tests::open_db_and_store_only`).
pub(super) async fn open_db_and_store_only(handler: &ShamirDbHandler, mode: u16) {
    let mut batch = Batch::new();
    batch.chmod(
        "db",
        shamir_query_builder::ddl::chmod(
            ResourceRef::Database {
                database: "app".into(),
            },
            mode,
        )
        .hmac("read-refusal-uniformity-test")
        .build()
        .expect("build chmod db"),
    );
    batch.chmod(
        "store",
        shamir_query_builder::ddl::chmod(
            ResourceRef::Store {
                store: ["app".into(), "main".into()],
            },
            mode,
        )
        .hmac("read-refusal-uniformity-test")
        .build()
        .expect("build chmod store"),
    );
    tokio::time::timeout(
        CALL_TIMEOUT,
        handler
            .db()
            .execute_as(Actor::System, "app", &batch.build()),
    )
    .await
    .expect("admin chmod must complete within the 120s bound")
    .expect("admin chmod must succeed");
}

/// Extract the WHOLE wire error (code AND message), panicking on a
/// non-error response. Comparing the pair is what makes the refusal parity
/// whole-response, not code-only.
pub(super) fn error_pair_of(resp: DbResponse, context: &str) -> (String, String) {
    match resp {
        DbResponse::Error { fault } => {
            let (code, message) = crate::db_handler::db_fault_parts(&fault);
            (code, message)
        }
        other => panic!("{context}: expected an error, got {other:?}"),
    }
}

pub(super) async fn batch_read_req(handler: &ShamirDbHandler, table: &str) -> DbRequest {
    let mut batch = Batch::new();
    batch.id(1);
    batch
        .try_query("read", Query::with_repo("main", table))
        .expect("build batch read query");
    let mut batch = batch.build();
    declare_live_scopes(handler.db(), "app", &mut batch).await;
    DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "app".to_string(),
        batch,
    }
}

/// Give the uniformity fixture enough rows for a page_size-1 cursor to keep
/// a live cursor (its first page must report `has_more`).
pub(super) async fn seed_extra_items(handler: &ShamirDbHandler) {
    let (resolver, scope) = repo_scope_named(handler.db(), "main", &["id", "v"]).await;
    let mut b = Batch::new();
    b.id(2);
    b.scopes([scope]);
    b.insert(
        "extra0",
        insert("items")
            .row(doc! { "id" => "k001", "v" => 1_i64 })
            .build(resolver.as_ref())
            .expect("build insert"),
    );
    b.insert(
        "extra1",
        insert("items")
            .row(doc! { "id" => "k002", "v" => 2_i64 })
            .build(resolver.as_ref())
            .expect("build insert"),
    );
    tokio::time::timeout(
        CALL_TIMEOUT,
        handler
            .db()
            .execute_as(Actor::User(principal64([0xAB; 16])), "app", &b.build()),
    )
    .await
    .expect("seed must complete within the 120s bound")
    .expect("seed must succeed");
}

/// Chmod `app.main.items` to `mode` as the System actor.
pub(super) async fn chmod_items_table_to(handler: &ShamirDbHandler, mode: u16) {
    let mut batch = Batch::new();
    batch.chmod(
        "table",
        shamir_query_builder::ddl::chmod(
            ResourceRef::Table {
                table: ["app".into(), "main".into(), "items".into()],
            },
            mode,
        )
        .hmac("cursor-quarantine-fetch-refusal-test")
        .build()
        .expect("build chmod table"),
    );
    tokio::time::timeout(
        CALL_TIMEOUT,
        handler
            .db()
            .execute_as(Actor::System, "app", &batch.build()),
    )
    .await
    .expect("chmod must complete within the 120s bound")
    .expect("chmod must succeed");
}

/// Drop `app.main.items` through the engine's admission-checked path.
pub(super) async fn drop_items_table(handler: &ShamirDbHandler) {
    let db = handler.db().get_db("app").expect("app database");
    let removed = tokio::time::timeout(CALL_TIMEOUT, db.drop_table("main", "items"))
        .await
        .expect("drop must complete within the 120s bound")
        .expect("drop must succeed");
    assert!(removed, "the fixture table must actually be dropped");
}

/// The byte budget the park test holds for the whole parked window. The
/// handler's `max_result_size_bytes` is deliberately bigger, so its upfront
/// reservation cannot fit while the test holds this slice.
pub(super) const SMALL_BUDGET: usize = 64;

/// The handler result cap used by the parked fixture (bigger than
/// `SMALL_BUDGET`, bigger than the seeded record's encoded size).
pub(super) const PARKED_RESULT_CAP: usize = 1024;

/// Limits of the parked fixture: a finite result cap (so the upfront
/// reservation is armed) and the single in-flight slot the park rendezvous
/// observes.
pub(super) fn parked_limits() -> QueryLimitsCap {
    QueryLimitsCap {
        max_result_size_bytes: PARKED_RESULT_CAP,
        max_in_flight_requests_per_session: 1,
        ..QueryLimitsCap::UNLIMITED
    }
}

/// Handler over an in-memory `ShamirDb` with `app/{main,side}.items`,
/// owned by alice (principal `[0xAB; 16]` — same identity the alice
/// session carries, so alice is the owner). `main` is seeded with one
/// row `{ id: "k000", v: 0 }`; `side` stays empty for the
/// non-replicated-repo assertions. The enforced 0o700 default keeps
/// bob out of everything until a test chmod's levels open.
///
/// With an EXPLICIT byte budget: the park test hands in the budget it holds
/// for the whole parked window, so the point read's upfront reservation
/// (step 6 of `get_record`) cannot fit and the read parks.
pub(super) async fn build_handler_with_budget(
    byte_budget: ByteBudget,
    query_limits: QueryLimitsCap,
) -> ShamirDbHandler {
    let shamir = tokio::time::timeout(CALL_TIMEOUT, ShamirDb::init_memory())
        .await
        .expect("init must complete within the 120s bound")
        .expect("init shamir");
    let owner = Actor::User(principal64([0xAB; 16]));
    tokio::time::timeout(CALL_TIMEOUT, shamir.create_db_as("app", owner.clone()))
        .await
        .expect("create_db must complete within the 120s bound")
        .expect("create_db");
    for repo in ["main", "side"] {
        let cfg =
            RepoConfig::new(repo, BoxRepoFactory::in_memory()).add_table(TableConfig::new("items"));
        tokio::time::timeout(CALL_TIMEOUT, shamir.add_repo_as("app", cfg, owner.clone()))
            .await
            .expect("add repo must complete within the 120s bound")
            .expect("add repo");
    }

    let (resolver, scope) = repo_scope_named(&shamir, "main", &["id", "v"]).await;
    let mut b = Batch::new();
    b.id(1);
    b.scopes([scope]);
    b.insert(
        "seed_k000",
        insert("items")
            .row(doc! { "id" => "k000", "v" => 0_i64 })
            .build(resolver.as_ref())
            .expect("build insert"),
    );
    tokio::time::timeout(CALL_TIMEOUT, shamir.execute_as(owner, "app", &b.build()))
        .await
        .expect("seed row must complete within the 120s bound")
        .expect("seed row");

    ShamirDbHandler::new(Arc::new(shamir))
        .with_cursor_limits(CursorLimitsCap::UNLIMITED)
        .with_query_limits(query_limits)
        .with_byte_budget(byte_budget)
}

/// Insert one row through the ENGINE's real `execute_as` path and return
/// its STORAGE `RecordId` — the id-keyed `QueryRecord::Full` row the
/// write result carries (design §14), never any payload
/// field.
pub(super) async fn insert_row_and_get_storage_id(
    handler: &ShamirDbHandler,
    payload_id: &str,
) -> RecordId {
    let (resolver, scope) = repo_scope_named(handler.db(), "main", &["id", "v"]).await;
    let mut b = Batch::new();
    b.scopes([scope]);
    b.insert(
        "row",
        insert("items")
            .row(doc! { "id" => payload_id, "v" => 1_i64 })
            .build(resolver.as_ref())
            .expect("build insert"),
    );
    let response = tokio::time::timeout(
        CALL_TIMEOUT,
        handler.db().execute_as(Actor::System, "app", &b.build()),
    )
    .await
    .expect("engine insert must complete within the 120s bound")
    .expect("engine insert must succeed");
    let result = response
        .results
        .get(&OpSlot(0))
        .expect("insert op slot returned");
    match result.records.first() {
        Some(QueryRecord::Full(_, id)) => id.expect("insert must carry the storage RecordId"),
        other => panic!("expected an id-keyed write-result row, got {other:?}"),
    }
}

pub(super) fn expect_error(resp: DbResponse, code: &str, context: &str) {
    match resp {
        DbResponse::Error { ref fault } => {
            assert_eq!(crate::db_handler::db_fault_label(fault), code, "{context}")
        }
        other => panic!("{context}: expected error code '{code}', got {other:?}"),
    }
}

pub(super) async fn get_record_req(handler: &ShamirDbHandler, key: RecordId) -> DbRequest {
    get_record("app", "main", "items", key, main_inc(handler).await)
}

/// Drive the point read until it is parked at the upfront budget reservation
/// with the pre-budget resolution (and the pre-park quarantine probe) already
/// done. The session's single request slot is the observable: while we can
/// still take it ourselves the child has not reached step 3, so poll the child
/// once (it must stay Pending, the budget is held); once we cannot take it,
/// the child took it and ran the synchronous step 4/5 code in the same poll,
/// so the capture is done. Sleep/yield free.
pub(super) async fn drive_to_capture<F: Future<Output = DbResponse>>(
    read: &mut Pin<Box<F>>,
    session: &Session,
) {
    // The spin bound turns an unexpected liveness bug into a fast, clear
    // failure instead of a hang (a healthy in-memory read advances or parks
    // in a handful of polls).
    let mut polls = 0u32;
    loop {
        if let Some(probe) = session.try_acquire_request_slot(1) {
            drop(probe);
            let polled =
                std::future::poll_fn(|cx| std::task::Poll::Ready(Future::poll(read.as_mut(), cx)))
                    .await;
            assert!(
                polled.is_pending(),
                "the point read must park on the held budget, not complete"
            );
            polls += 1;
            assert!(
                polls <= 100_000,
                "the point read never reached the budget park"
            );
        } else {
            return;
        }
    }
}
