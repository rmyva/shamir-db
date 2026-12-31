//! Read-outcome audit coverage for the typed `DbRequest::GetRecord` point
//! read: one names-only audit record per successful read, and the `slow
//! query` WARN mirroring the batch path.
//!
//! Moved out of `cursor/get_record_tests.rs` (layout cap) together with the
//! fixture helpers those two tests need. The fixture mirrors that file's
//! in-memory `app/{main,side}.items` handler; every await stays bounded by
//! the same 120 s timeout.

use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tracing::field::{Field, Visit};
use tracing::instrument::WithSubscriber;
use tracing::{Event, Subscriber};
use tracing_subscriber::layer::{Context, Layer, SubscriberExt};

use shamir_connect::common::time::UnixNanos;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::audit_chain::{
    AuditAppender, AuditChain, AuditChainWriter, AuditEntry,
};
use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::dispatch::RequestHandler;
use shamir_connect::server::session::{Session, SessionPermissions};

use shamir_db::access::{principal64, Actor, ResourceMeta, ResourcePath};
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::ShamirDb;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::cursor::{create_cursor, fetch_next};
use shamir_query_builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_query_builder::doc;
use shamir_query_builder::query::Query;
use shamir_query_builder::wire::admin::get_record;
use shamir_query_builder::write::insert;
use shamir_query_types::read::QueryRecord;
use shamir_query_types::read::{FieldId, OpSlot, ScopeTable};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::{DbRequest, DbResponse};

use shamir_types::types::record_id::RecordId;

use crate::db_handler::config::{CursorLimitsCap, QueryLimitsCap, SlowQueryConfig};
use crate::db_handler::handler::ShamirDbHandler;

const ALICE_SID: [u8; 32] = [0xAA; 32];
/// Generous per-call bound (hang detector; slow Windows runner).
const CALL_TIMEOUT: Duration = Duration::from_secs(120);

/// Resolver + wire scope fence for one `app` repo, built the public way
/// (see `cursor/get_record_tests.rs::repo_scope_named`): touch the fields
/// in the repo interner and mint the write-admission dictionary
/// incarnation.
async fn repo_scope_named(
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

/// The 16-byte dictionary-incarnation fence for `app`/`repo`; zero bytes
/// when the db or repo is absent (a typed refusal fires before scope
/// validation there, so the value is immaterial).
async fn repo_inc(handler: &ShamirDbHandler, repo: &str) -> [u8; 16] {
    let Some(db) = handler.db().get_db("app") else {
        return [0u8; 16];
    };
    let Some(instance) = db.get_repo(repo) else {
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

fn alice_session() -> Session {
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

fn bob_session() -> Session {
    let mut s = Session::new(
        [0xAC; 16],
        "bob".into(),
        SessionPermissions::from_roles(vec!["read_write".into()]),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0u8; 32],
        UnixNanos::now().as_u64(),
    );
    s.session_id = [0xBB; 32];
    s
}

/// Handler over an in-memory `ShamirDb` with `app/{main,side}.items`,
/// owned by alice (principal `[0xAB; 16]` — same identity the alice
/// session carries, so alice is the owner). `main` is seeded with one
/// row `{ id: "k000", v: 0 }`; `side` stays empty. The database and
/// stores are open while the target table remains at its enforced 0o700 default.
async fn build_handler(query_limits: QueryLimitsCap) -> ShamirDbHandler {
    let shamir = tokio::time::timeout(CALL_TIMEOUT, ShamirDb::init_memory())
        .await
        .expect("init must complete within the 120s bound")
        .expect("init shamir");
    let owner = Actor::User(principal64([0xAB; 16]));
    tokio::time::timeout(CALL_TIMEOUT, shamir.create_db_as("app", owner.clone()))
        .await
        .expect("create_db must complete within the 120s bound")
        .expect("create_db");
    let open = ResourceMeta::open();
    tokio::time::timeout(
        CALL_TIMEOUT,
        shamir.set_resource_meta(&ResourcePath::database("app"), &open),
    )
    .await
    .expect("open database must complete within the 120s bound")
    .expect("open database");
    for repo in ["main", "side"] {
        let cfg =
            RepoConfig::new(repo, BoxRepoFactory::in_memory()).add_table(TableConfig::new("items"));
        tokio::time::timeout(CALL_TIMEOUT, shamir.add_repo_as("app", cfg, owner.clone()))
            .await
            .expect("add repo must complete within the 120s bound")
            .expect("add repo");
    }
    tokio::time::timeout(
        CALL_TIMEOUT,
        shamir.set_resource_meta(&ResourcePath::store("app", "main"), &open),
    )
    .await
    .expect("open store must complete within the 120s bound")
    .expect("open store");

    let handler = ShamirDbHandler::new(Arc::new(shamir.clone()))
        .with_cursor_limits(CursorLimitsCap::UNLIMITED)
        .with_query_limits(query_limits);
    let owner = Actor::User(principal64([0xAB; 16]));
    let (resolver, scope) = repo_scope_named(&shamir, "main", &["id", "v"]).await;
    let mut b = Batch::new();
    b.id(1);
    b.scopes([scope]);
    b.insert(
        "seed_k000",
        insert("items")
            .row(doc! { "id" => "k000", "v" => 0_i64 })
            .build(resolver.as_ref())
            .expect("seed insert builds"),
    );
    let response = tokio::time::timeout(
        CALL_TIMEOUT,
        handler.db().execute_as(owner, "app", &b.build()),
    )
    .await
    .expect("seed row within bound")
    .expect("seed row");
    match response
        .results
        .get(&OpSlot(0))
        .and_then(|result| result.records.first())
    {
        Some(QueryRecord::Full(_, id)) => {
            id.expect("seed id");
        }
        other => panic!("expected an id-keyed seed row, got {other:?}"),
    }
    handler
}

/// Send a wire request through the REAL `RequestHandler::handle`,
/// bounded by `CALL_TIMEOUT`.
async fn send(handler: &ShamirDbHandler, session: &Session, req: DbRequest) -> DbResponse {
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

fn cursor_create_req(incarnation: [u8; 16]) -> DbRequest {
    create_cursor(
        "app",
        Query::with_repo("main", "items")
            .build()
            .expect("query builds"),
        10,
        "main",
        incarnation,
    )
}

/// Insert one row through the ENGINE's real `execute_as` path and return
/// its STORAGE `RecordId` — the id-keyed `QueryRecord::Full` row the
/// write result carries (design §14), never any payload field. The insert deliberately does NOT go through the handler's
/// wire path: the result-size fixtures configure an 8-byte
/// `max_result_size_bytes` cap on the handler, which would reject the
/// insert's OWN batch response with `result_too_large` before any
/// point read could ever be sent. Seeding happens below the fixture's
/// budget so only the measured request is under the cap.
async fn insert_row_and_get_storage_id(handler: &ShamirDbHandler, payload_id: &str) -> RecordId {
    let (resolver, scope) = repo_scope_named(handler.db(), "main", &["id", "v"]).await;
    let mut b = Batch::new();
    b.scopes([scope]);
    b.insert(
        "row",
        insert("items")
            .row(doc! { "id" => payload_id, "v" => 1_i64 })
            .build(resolver.as_ref())
            .expect("insert builds"),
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
        .expect("insert alias returned");
    match result.records.first() {
        Some(QueryRecord::Full(_, id)) => id.expect("insert must carry the storage RecordId"),
        other => panic!("expected an id-keyed write-result row, got {other:?}"),
    }
}

async fn get_record_req(handler: &ShamirDbHandler, key: RecordId) -> DbRequest {
    get_record("app", "main", "items", key, repo_inc(handler, "main").await)
}

/// Append sink copied from the shape-reset audit fixture: records every
/// `AuditChainWriter` append so the test can inspect the emitted entries.
#[derive(Default)]
struct CapturedAudit(Mutex<Vec<AuditEntry>>);

impl AuditAppender for CapturedAudit {
    fn append_entry(&self, entry: &AuditEntry) -> Result<(), std::io::Error> {
        self.0.lock().expect("audit mutex").push(entry.clone());
        Ok(())
    }

    fn checkpoint(&self, _: u64, _: &[u8; 32]) -> Result<(), std::io::Error> {
        Ok(())
    }
}

fn audit_writer() -> (Arc<CapturedAudit>, Arc<AuditChainWriter>) {
    let captured = Arc::new(CapturedAudit::default());
    let writer = Arc::new(AuditChainWriter::new(
        AuditChain::new([0x42; 32]),
        captured.clone(),
    ));
    (captured, writer)
}

fn captured_entries(captured: &CapturedAudit) -> Vec<AuditEntry> {
    captured.0.lock().expect("audit mutex").clone()
}

fn assert_refused_event(entries: &[AuditEntry], operation: &str, outcome: &str) {
    assert_eq!(entries.len(), 1, "one refusal must yield exactly one event");
    let entry = &entries[0];
    assert_eq!(entry.event, operation);
    assert_eq!(entry.result, outcome);
    assert_eq!(entry.transport, "tcp");
    let details: serde_json::Value = rmp_serde::from_slice(&entry.details_canonical_msgpack)
        .expect("decode names-only refusal details");
    let object = details.as_object().expect("refusal details object");
    let mut keys: Vec<_> = object.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["class", "db", "outcome", "repo", "table"]);
    assert_eq!(object["class"], "security");
    assert_eq!(object["db"], "app");
    assert_eq!(object["repo"], "main");
    assert_eq!(object["table"], "items");
    assert_eq!(object["outcome"], outcome);
}

/// Test-owned capture for slow-query WARN events, isolated from other tests.
type SlowQueryRecords = Arc<Mutex<Vec<(String, String)>>>;

#[derive(Clone)]
struct SlowQueryCapture(SlowQueryRecords);

#[derive(Default)]
struct EventFields(Vec<String>);

impl Visit for EventFields {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.0.push(format!("{}={value:?}", field.name()));
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        self.0.push(format!("{}={value:?}", field.name()));
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.0.push(format!("{}={value}", field.name()));
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        self.0.push(format!("{}={value}", field.name()));
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.0.push(format!("{}={value}", field.name()));
    }
}

impl<S: Subscriber> Layer<S> for SlowQueryCapture {
    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        let mut fields = EventFields::default();
        event.record(&mut fields);
        let message = fields.0.join(" ");
        if message.contains("slow query") {
            self.0
                .lock()
                .expect("slow-query capture mutex")
                .push((event.metadata().level().to_string(), message));
        }
    }
}

fn slow_query_dispatch() -> (tracing::Dispatch, SlowQueryRecords) {
    let records = Arc::new(Mutex::new(Vec::new()));
    let subscriber = tracing_subscriber::registry().with(SlowQueryCapture(records.clone()));
    (tracing::Dispatch::new(subscriber), records)
}

/// Carry the test dispatch into the task that polls the request future.
async fn send_captured(
    handler: &ShamirDbHandler,
    session: &Session,
    req: DbRequest,
    dispatch: &tracing::Dispatch,
) -> DbResponse {
    send(handler, session, req)
        .with_subscriber(dispatch.clone())
        .await
}

/// Successful point reads retain exactly their original names-only `ok` observability event.
/// The distinct cursor-creation control below verifies that a successful read leaves
/// both the pending queue and appended Security-audit log empty.
#[tokio::test]
async fn get_record_emits_one_names_only_audit_record() {
    let handler = build_handler(QueryLimitsCap::UNLIMITED).await;
    let session = alice_session();
    let storage_id = insert_row_and_get_storage_id(&handler, "k001").await;

    let (captured, writer) = audit_writer();
    let handler = handler.with_audit_writer(writer);

    let resp = send(
        &handler,
        &session,
        get_record_req(&handler, storage_id).await,
    )
    .await;
    assert!(
        matches!(resp, DbResponse::Record { .. }),
        "the point read must succeed: {resp:?}"
    );

    assert!(
        handler.cancel_refusal_audit().drain().await,
        "audit queue did not drain"
    );
    assert_eq!(handler.cancel_refusal_audit().global_held_for_test(), 0);
    let entries = captured_entries(&captured);
    assert_eq!(
        entries.len(),
        1,
        "exactly one audit record per successful typed read"
    );
    let entry = &entries[0];
    assert_eq!(entry.event, "get_record");
    assert_eq!(entry.result, "ok");
    assert_eq!(handler.cancel_refusal_audit().global_held_for_test(), 0);
    assert_eq!(handler.cancel_refusal_audit().dropped_count(), 0);
    assert_eq!(entry.user, session.username);
    assert_eq!(&entry.session_id_prefix[..], &session.session_id[..8]);

    let details: serde_json::Value =
        rmp_serde::from_slice(&entry.details_canonical_msgpack).expect("decode details");
    let object = details.as_object().expect("details object");
    let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec!["db", "repo", "table"],
        "the record carries the scope names only"
    );
    assert_eq!(object["db"].as_str(), Some("app"));
    assert_eq!(object["repo"].as_str(), Some("main"));
    assert_eq!(object["table"].as_str(), Some("items"));

    let encoded = &entry.details_canonical_msgpack;
    assert!(
        !encoded
            .windows(b"k001".len())
            .any(|window| window == b"k001"),
        "the seeded payload literal must never enter the audit chain"
    );
}

/// Catches the old no-security/one-record behavior with two refusals, and
/// detects scope or outcome leakage in each emitted refusal record.
#[tokio::test]
async fn get_record_refusal_emits_one_security_audit_record() {
    let handler = build_handler(QueryLimitsCap::UNLIMITED).await;
    let storage_id = insert_row_and_get_storage_id(&handler, "k001").await;

    let (captured, writer) = audit_writer();
    let handler = handler.with_audit_writer(writer);

    let session = bob_session();
    let mut responses = Vec::new();
    for table in ["absent", "items"] {
        if table == "items" {
            let closed = ResourceMeta {
                owner: Actor::User(principal64([0xAB; 16])),
                group: None,
                mode: 0o700,
            };
            tokio::time::timeout(
                CALL_TIMEOUT,
                handler
                    .db()
                    .set_resource_meta(&ResourcePath::table("app", "main", "items"), &closed),
            )
            .await
            .expect("close table must complete within the 120s bound")
            .expect("close table");
        }
        let request = if table == "absent" {
            get_record(
                "app",
                "main",
                "absent",
                storage_id,
                repo_inc(&handler, "main").await,
            )
        } else {
            get_record_req(&handler, storage_id).await
        };
        let resp = send(&handler, &session, request).await;
        match resp {
            DbResponse::Error { fault } => {
                let (code, message) = crate::db_handler::db_fault_parts(&fault);
                responses.push((code, message))
            }
            other => panic!("expected unavailable-table refusal, got {other:?}"),
        }
    }
    assert_eq!(
        responses,
        vec![
            ("unknown_table".to_owned(), "unknown_table".to_owned()),
            ("unknown_table".to_owned(), "unknown_table".to_owned()),
        ],
        "both unavailable-table refusals must be indistinguishable"
    );

    assert!(
        handler.cancel_refusal_audit().drain().await,
        "audit queue did not drain"
    );
    let entries = captured_entries(&captured);
    assert_eq!(
        entries.len(),
        2,
        "both refusals must emit one security event"
    );
    let mut table_names = Vec::new();
    for entry in &entries {
        assert_eq!(entry.event, "get_record");
        assert_eq!(entry.result, "unknown_table");
        let details: serde_json::Value = rmp_serde::from_slice(&entry.details_canonical_msgpack)
            .expect("decode names-only refusal details");
        let object = details.as_object().expect("refusal details object");
        let mut keys: Vec<_> = object.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["class", "db", "outcome", "repo", "table"]);
        assert_eq!(object["class"], "security");
        assert_eq!(object["db"], "app");
        assert_eq!(object["repo"], "main");
        assert_eq!(object["outcome"], "unknown_table");
        let table = object["table"]
            .as_str()
            .expect("refusal table name must be a string");
        assert!(matches!(table, "absent" | "items"));
        table_names.push(table.to_owned());
    }
    table_names.sort_unstable();
    assert_eq!(table_names, ["absent", "items"]);
}

/// Successful cursor creation emits no audit record; the point-read success event above
/// is a separate behavior and is not part of this negative control.
#[tokio::test]
async fn successful_cursor_creation_emits_no_security_refusal_event() {
    let handler = build_handler(QueryLimitsCap::UNLIMITED).await;
    let (captured, writer) = audit_writer();
    let handler = handler.with_audit_writer(writer);
    assert!(matches!(
        send(
            &handler,
            &alice_session(),
            cursor_create_req(repo_inc(&handler, "main").await),
        )
        .await,
        DbResponse::CursorPage { .. }
    ));
    assert_eq!(
        handler.cancel_refusal_audit().global_held_for_test(),
        0,
        "successful cursor creation admits no refusal-audit job before drain"
    );
    assert!(
        captured_entries(&captured).is_empty(),
        "successful cursor creation appends no refusal-audit event before drain"
    );
    assert!(
        handler.cancel_refusal_audit().drain().await,
        "all queues drain"
    );
    assert_eq!(handler.cancel_refusal_audit().global_held_for_test(), 0);
    assert!(
        captured_entries(&captured).is_empty(),
        "successful cursor creation leaves the appended audit log empty after drain"
    );
}

/// Discriminates creation refusal auditing by query-version refusal and checks exact event scope/result.
#[tokio::test]
async fn create_cursor_refusal_emits_security_event() {
    let handler = build_handler(QueryLimitsCap::UNLIMITED).await;
    let (captured, writer) = audit_writer();
    let handler = handler.with_audit_writer(writer);
    let mut request = cursor_create_req(repo_inc(&handler, "main").await);
    if let DbRequest::CreateCursor { query_version, .. } = &mut request {
        *query_version = u32::MAX;
    }
    let response = send(&handler, &alice_session(), request).await;
    assert!(
        matches!(response, DbResponse::Error { ref fault } if fault.code == shamir_query_types::wire::WireFaultCode::UnsupportedQueryVersion)
    );
    assert!(
        handler.cancel_refusal_audit().drain().await,
        "queue drain bounded"
    );
    assert_refused_event(
        &captured_entries(&captured),
        "create_cursor",
        "unsupported_query_version",
    );
}

/// The names of a refused request are its raw text, up to a whole frame of it:
/// the event keeps a bounded beginning, which says that it was cut.
#[tokio::test]
async fn a_refusal_event_keeps_only_the_beginning_of_a_long_name() {
    let handler = build_handler(QueryLimitsCap::UNLIMITED).await;
    let id = insert_row_and_get_storage_id(&handler, "k001").await;
    let incarnation = repo_inc(&handler, "main").await;
    let (captured, writer) = audit_writer();
    let handler = handler.with_audit_writer(writer);
    let long = "\u{439}".repeat(9000);
    let query = Query::with_repo("main", "items").build().expect("query");
    for request in [
        get_record(&long, "main", "items", id, incarnation),
        // One byte before the two of each letter: the cut is inside of one.
        get_record(format!("x{long}"), "main", "items", id, incarnation),
        create_cursor(&long, query, 10, "main", incarnation),
    ] {
        let response = send(&handler, &alice_session(), request).await;
        assert!(matches!(response, DbResponse::Error { .. }));
    }
    assert!(
        handler.cancel_refusal_audit().drain().await,
        "audit queue did not drain"
    );
    let mut names: Vec<String> = captured_entries(&captured)
        .iter()
        .map(|entry| {
            let details: serde_json::Value =
                rmp_serde::from_slice(&entry.details_canonical_msgpack).expect("details");
            details["db"].as_str().expect("a name").to_owned()
        })
        .collect();
    names.sort_unstable();
    let cut = format!("{}...[cut, 18000 bytes]", "\u{439}".repeat(117));
    assert_eq!(cut.len(), 255);
    let inside = format!("x{}...[cut, 18001 bytes]", "\u{439}".repeat(116));
    assert_eq!(names, [inside, cut.clone(), cut]);
}

/// Discriminates FetchNext registry lookup refusal from read-success handling; metadata uses safe names only when no cursor exists.
#[tokio::test]
async fn fetch_next_registry_refusal_emits_security_event() {
    let handler = build_handler(QueryLimitsCap::UNLIMITED).await;
    let (captured, writer) = audit_writer();
    let handler = handler.with_audit_writer(writer);
    let response = send(&handler, &alice_session(), fetch_next(0_u64, None)).await;
    assert!(
        matches!(response, DbResponse::Error { ref fault } if fault.code == shamir_query_types::wire::WireFaultCode::CursorNotFound)
    );
    assert!(
        handler.cancel_refusal_audit().drain().await,
        "queue drain bounded"
    );
    let entries = captured_entries(&captured);
    assert_eq!(entries.len(), 1);
    let entry = &entries[0];
    assert_eq!(entry.event, "fetch_next");
    assert_eq!(entry.result, "cursor_not_found");
    let details: serde_json::Value =
        rmp_serde::from_slice(&entry.details_canonical_msgpack).expect("details");
    let object = details.as_object().expect("details object");
    assert_eq!(object["class"], "security");
    assert_eq!(object["db"], "unknown");
    assert_eq!(object["repo"], "unknown");
    assert_eq!(object["table"], "unknown");
    assert_eq!(object["outcome"], "cursor_not_found");
    assert!(object.get("repeated").is_none());
}

/// Discriminates a registered known-table refusal from a second lookup after removal.
#[tokio::test]
async fn refused_fetch_after_table_acl_revocation_audits_original_scope() {
    let handler = build_handler(QueryLimitsCap::UNLIMITED).await;
    let owner = Actor::User(principal64([0xAB; 16]));
    for path in [
        ResourcePath::database("app"),
        ResourcePath::store("app", "main"),
        ResourcePath::table("app", "main", "items"),
    ] {
        tokio::time::timeout(
            CALL_TIMEOUT,
            handler.db().set_resource_meta(
                &path,
                &ResourceMeta {
                    owner: owner.clone(),
                    group: None,
                    mode: 0o777,
                },
            ),
        )
        .await
        .expect("open ACL within bound")
        .expect("open ACL");
    }
    // A one-row page over two rows guarantees that creation registers a live cursor.
    insert_row_and_get_storage_id(&handler, "k002").await;
    let (captured, writer) = audit_writer();
    let handler = handler.with_audit_writer(writer);
    let session = bob_session();
    let cursor_id = match send(
        &handler,
        &session,
        create_cursor(
            "app",
            Query::with_repo("main", "items")
                .build()
                .expect("query builds"),
            1,
            "main",
            repo_inc(&handler, "main").await,
        ),
    )
    .await
    {
        DbResponse::CursorPage {
            cursor_id,
            has_more: true,
            ..
        } => cursor_id,
        other => panic!("expected non-final page and live cursor for bob: {other:?}"),
    };
    let closed = ResourceMeta {
        owner: Actor::User(principal64([0xAB; 16])),
        group: None,
        mode: 0o700,
    };
    tokio::time::timeout(
        CALL_TIMEOUT,
        handler
            .db()
            .set_resource_meta(&ResourcePath::table("app", "main", "items"), &closed),
    )
    .await
    .expect("revoke table Read within bound")
    .expect("revoke table Read");
    assert!(matches!(
        send(&handler, &session, fetch_next(cursor_id, None)).await,
        DbResponse::Error { ref fault } if fault.code == shamir_query_types::wire::WireFaultCode::UnknownTable
    ));
    assert_eq!(
        handler.cursor_registry().len(),
        0,
        "refused read closes cursor"
    );
    assert!(
        handler.cancel_refusal_audit().drain().await,
        "audit queue drains"
    );
    assert_refused_event(&captured_entries(&captured), "fetch_next", "unknown_table");
}

/// Discriminates refused-read audit from an ordinary refused DDL operation.
#[tokio::test]
async fn non_read_refusal_emits_no_refused_read_event() {
    let handler = build_handler(QueryLimitsCap::UNLIMITED).await;
    let (captured, writer) = audit_writer();
    let handler = handler.with_audit_writer(writer);
    let (resolver, scope) = repo_scope_named(handler.db(), "main", &["id", "v"]).await;
    let mut batch = Batch::new();
    batch.scopes([scope]);
    batch.insert(
        "denied_insert",
        insert("items")
            .row(doc! { "id" => "denied-audit", "v" => 2_i64 })
            .build(resolver.as_ref())
            .expect("insert builds"),
    );
    let response = send(
        &handler,
        &bob_session(),
        DbRequest::Execute {
            query_version: crate::version::CURRENT_QUERY_LANG_VERSION,
            db: "app".into(),
            batch: batch.build(),
        },
    )
    .await;
    assert!(
        matches!(&response, DbResponse::Error { ref fault } if crate::db_handler::db_fault_label(fault) == "access_denied"),
        "the ordinary user's table-Write denial is an actual refusal: {response:?}"
    );
    assert_eq!(
        handler.cancel_refusal_audit().global_held_for_test(),
        0,
        "refused non-read operation creates no read-audit admission before drain"
    );
    assert!(
        handler.cancel_refusal_audit().drain().await,
        "queue drain bounded"
    );
    assert!(
        captured_entries(&captured).is_empty(),
        "non-read refusal emits no audit log event: {response:?}"
    );
}

/// threshold 0 stays silent and a crossed threshold emits one record for
/// `db="app"` with `queries=1`.
///
/// Catches: no WARN at all (the parent behaviour), a disabled threshold that
/// still logs, and a WARN missing the mirror field names.
#[tokio::test]
async fn get_record_logs_slow_query_past_the_threshold_and_not_when_disabled() {
    let (dispatch, captured) = slow_query_dispatch();
    let session = alice_session();

    let disabled = build_handler(QueryLimitsCap::UNLIMITED)
        .await
        .with_slow_query(SlowQueryConfig::from_ms(0));
    let id = insert_row_and_get_storage_id(&disabled, "k101").await;
    assert!(matches!(
        send_captured(
            &disabled,
            &session,
            get_record_req(&disabled, id).await,
            &dispatch
        )
        .await,
        DbResponse::Record { .. }
    ));
    assert!(
        captured
            .lock()
            .expect("slow-query capture mutex")
            .is_empty(),
        "threshold 0 must disable the WARN"
    );

    // The elapsed value is pinned, so the WARN decision never depends on the
    // real read.
    let enabled = build_handler(QueryLimitsCap::UNLIMITED)
        .await
        .with_slow_query(SlowQueryConfig {
            threshold_us: 1_000,
        })
        .with_slow_query_elapsed(1_001);
    let id = insert_row_and_get_storage_id(&enabled, "k102").await;
    assert!(matches!(
        send_captured(
            &enabled,
            &session,
            get_record_req(&enabled, id).await,
            &dispatch
        )
        .await,
        DbResponse::Record { .. }
    ));

    let records = captured.lock().expect("slow-query capture mutex");
    assert_eq!(records.len(), 1, "exactly one slow-query WARN");
    let (level, _message) = &records[0];
    assert_eq!(level, "WARN");
}

/// A batch that ends in an error is as slow as one that succeeds.
#[tokio::test]
async fn failed_batch_past_the_threshold_is_logged_with_its_outcome() {
    let (dispatch, captured) = slow_query_dispatch();
    let handler = build_handler(QueryLimitsCap::UNLIMITED)
        .await
        .with_slow_query(SlowQueryConfig {
            threshold_us: 1_000,
        })
        .with_slow_query_elapsed(1_001);
    let mut batch = Batch::new();
    batch
        .id(1)
        .try_query("rows", Query::from("no_such_table"))
        .expect("query registers");
    let mut batch = batch.build();
    // Without its scope the batch is refused before it runs.
    crate::db_handler::declare_live_scopes(handler.db(), "app", &mut batch).await;
    let response = send_captured(
        &handler,
        &alice_session(),
        DbRequest::Execute {
            query_version: crate::version::CURRENT_QUERY_LANG_VERSION,
            db: "app".into(),
            batch,
        },
        &dispatch,
    )
    .await;
    assert!(
        matches!(response, DbResponse::Error { .. }),
        "an unknown table is refused: {response:?}"
    );
    let records = captured.lock().expect("slow-query capture mutex");
    assert_eq!(records.len(), 1, "exactly one slow-query WARN");
    let (level, message) = &records[0];
    assert_eq!(level, "WARN");
    assert!(message.contains("outcome=\"unknown_table\""), "{message}");
}

/// Requests that run queries outside `Execute` are as slow as a batch.
#[tokio::test]
async fn tx_execute_and_cursor_fetches_past_the_threshold_are_logged() {
    let (dispatch, captured) = slow_query_dispatch();
    let handler = build_handler(QueryLimitsCap::UNLIMITED)
        .await
        .with_slow_query(SlowQueryConfig {
            threshold_us: 1_000,
        })
        .with_slow_query_elapsed(1_001);
    insert_row_and_get_storage_id(&handler, "k001").await;
    let session = alice_session();

    let begin = DbRequest::TxBegin {
        query_version: crate::version::CURRENT_QUERY_LANG_VERSION,
        db: "app".into(),
        repo: "main".into(),
        isolation: None,
    };
    let DbResponse::TxOpened { tx_handle, .. } = send(&handler, &session, begin).await else {
        panic!("transaction opens");
    };
    let mut batch = Batch::new();
    batch
        .id(1)
        .try_query("rows", Query::from("items"))
        .expect("query registers");
    let mut batch = batch.build();
    crate::db_handler::declare_live_scopes(handler.db(), "app", &mut batch).await;
    let execute = DbRequest::TxExecute {
        query_version: crate::version::CURRENT_QUERY_LANG_VERSION,
        db: "app".into(),
        tx_handle,
        batch,
    };
    let reply = send_captured(&handler, &session, execute, &dispatch).await;
    assert!(matches!(reply, DbResponse::TxBatch { .. }), "{reply:?}");

    let create = create_cursor(
        "app",
        Query::with_repo("main", "items")
            .build()
            .expect("query builds"),
        1,
        "main",
        repo_inc(&handler, "main").await,
    );
    let DbResponse::CursorPage { cursor_id, .. } =
        send_captured(&handler, &session, create, &dispatch).await
    else {
        panic!("cursor opens");
    };
    let reply = send_captured(&handler, &session, fetch_next(cursor_id, None), &dispatch).await;
    assert!(matches!(reply, DbResponse::CursorPage { .. }), "{reply:?}");

    let records = captured.lock().expect("slow-query capture mutex");
    let requests = ["tx_execute", "create_cursor", "fetch_next"];
    assert_eq!(records.len(), requests.len(), "{records:?}");
    for (request, (level, message)) in requests.iter().zip(records.iter()) {
        assert_eq!(level, "WARN");
        assert!(message.contains(request), "{message}");
    }
}
