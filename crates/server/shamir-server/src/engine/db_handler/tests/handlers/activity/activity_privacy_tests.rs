//! Private deterministic privacy test for the R4b-1 activity view
//! (design §6 `activity_privacy_no_literals_or_credentials`, D3).
//!
//! Deterministic hold via the RI-15 byte-budget seam — no race polling,
//! no reliance on the listing's own (excluded) row: the budget is capped
//! at 2048 bytes and the test holds the FULL budget, then starts a
//! canary write batch whose 4096-byte upfront reservation cannot fit the
//! remaining 0. Registration happens BEFORE the budget acquire, so the
//! write stays visible as a `WaitingBudget` in-flight row while parked (one
//! explicit `Poll::Pending` proves the hold). The `ListActivity` page is
//! rendered with NO upfront budget reservation (R4b-1 follow-up): a
//! SECOND stamped session (an admin) lists `scope: All` while the budget
//! is fully saturated by the parked workload, still under the common
//! serialized byte/result limit (`max_result_size` 1024). BOTH the raw
//! response bytes AND the re-encoded page/rows are byte-scanned for the
//! canary literal, the 32-byte bearer sid, its 8-byte prefix and the
//! prefix's hex forms (contrast: the write REQUEST bytes do carry the
//! canary — the scan is sensitive). Dropping the permit lets the write
//! finish; the in-flight mirror returns to zero.

use std::future::{poll_fn, Future};
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::task::Poll;

use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::dispatch::RequestHandler;
use shamir_connect::server::session::{Session, SessionPermissions, SessionStore};

use shamir_db::access::{principal64, Actor};
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::{ShamirDb, SystemStoreConfig};

use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::LocalFieldDictionary;
use shamir_query_builder::query::Query;
use shamir_query_types::admin::activity::{
    ActivityKind, ActivityRequestState, ActivityRow, ActivityScope, CancelOutcome, ListActivityReq,
};
use shamir_query_types::admin::shape_stats::ListShapeStatsReq;
use shamir_query_types::batch::BatchLimits;
use shamir_query_types::read::FieldId;
use shamir_query_types::wire::codec::{wire_decode, wire_encode};

use crate::byte_budget::ByteBudget;
use crate::db_handler::handler::{DbResponse, ShamirDbHandler};
use crate::db_handler::DbRequest;
use crate::version::CURRENT_QUERY_LANG_VERSION;

/// Distinctive literal embedded in the held write's query — never a
/// credential, safe to name here.
const CANARY: &str = "PRIVACY-CANARY-9f31c4d7e2b8";
/// The fixture session's bearer sid bytes (distinctive tag prefix).
const SID_TAG: u8 = 0x5A;

// R4b step 4 — the shape-statistics half's distinctive traffic material:
// a dedicated table (schema-less, so the insert interns the fields), two
// field names, one string literal and one `$param` name. All of them ride
// the serialized REQUEST; none may ride the serialized `ShapeStatsPage`.
const SHAPE_TABLE: &str = "privacy_shape_table_4c1d9e";
const SHAPE_FIELD: &str = "privacy_field_9f31c4d7";
const SHAPE_FIELD_ALT: &str = "privacy_field_alt_38ab07";
const SHAPE_LITERAL: &str = "PRIVACY-SHAPE-LITERAL-7b2a5e";
const SHAPE_PARAM: &str = "privacy_param_5e8b1c";

/// Hard per-call bound: every await is bounded, never an unbounded
/// engine await.
const CALL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

fn alice_session() -> Session {
    let mut s = Session::new(
        [0xAB; 16],
        "alice".into(),
        SessionPermissions::new(false, false, vec!["read_write".into()]),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0u8; 32],
        1_000_000,
    );
    let mut sid = [0u8; 32];
    sid[0] = SID_TAG;
    sid[31] = 0x77;
    s.session_id = sid;
    s
}

/// The SECOND stamped session: an admin, whose `scope: All` listing must
/// succeed while the byte budget is fully saturated by the parked
/// workload (the listing reserves no budget — R4b-1 follow-up).
fn bob_admin_session() -> Session {
    let mut s = Session::new(
        [0xCD; 16],
        "bob".into(),
        SessionPermissions::new(true, false, Vec::new()),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0u8; 32],
        1_000_000,
    );
    let mut sid = [0u8; 32];
    sid[0] = SID_TAG;
    sid[31] = 0x88;
    s.session_id = sid;
    s
}

async fn fixture(root: &Path) -> (ShamirDbHandler, Arc<Session>, Arc<SessionStore>, ByteBudget) {
    let db = ShamirDb::init(SystemStoreConfig::Fjall(root.join("system")))
        .await
        .expect("init persistent database");
    let owner = Actor::User(principal64([0xAB; 16]));
    db.create_db_as("app", owner.clone())
        .await
        .expect("create_db");
    db.add_repo_as(
        "app",
        RepoConfig::new("main", BoxRepoFactory::fjall_raw(root.join("repos/main")))
            .add_table(TableConfig::new("items"))
            // R4b step 4: a table of its own for the shape-statistics half,
            // so the page scan also covers a DISTINCTIVE table name.
            .add_table(TableConfig::new(SHAPE_TABLE)),
        owner.clone(),
    )
    .await
    .expect("add repo");
    let open = shamir_types::access::ResourceMeta::open();
    for path in [
        shamir_types::access::ResourcePath::database("app"),
        shamir_types::access::ResourcePath::store("app", "main"),
        shamir_types::access::ResourcePath::table("app", "main", "items"),
        shamir_types::access::ResourcePath::table("app", "main", SHAPE_TABLE),
    ] {
        db.set_resource_meta(&path, &open)
            .await
            .expect("open resource");
    }

    // Distinctive bearer sid; the store stamps the minted activity handle.
    let store = Arc::new(SessionStore::new());
    let session = store.insert(alice_session().session_id, alice_session());

    let budget = ByteBudget::new(Some(2048));
    let handler = ShamirDbHandler::new(Arc::new(db))
        .with_byte_budget(budget.clone())
        .with_session_store(Arc::clone(&store));
    (handler, session, store, budget)
}

async fn canary_insert(
    handler: &ShamirDbHandler,
    limits: BatchLimits,
) -> shamir_query_types::batch::BatchRequest {
    let mut b = Batch::new();
    b.limits(limits);
    let (resolver, scope) = repo_scope(handler.db()).await;
    b.scopes([scope]);
    b.try_insert(
        "i",
        shamir_query_builder::write::insert("items").rows([shamir_query_builder::doc! {
            "n" => 1,
            "note" => CANARY,
        }]),
        resolver.as_ref(),
    )
    .expect("canary insert builder");
    b.build()
}

fn list_req() -> DbRequest {
    let mut b = Batch::new();
    b.limits(BatchLimits {
        // 1024 bytes: the common serialized byte/result limit still bounds
        // the page (enough for the alice and bob session rows plus the
        // held write's Request row). The page makes NO upfront budget
        // reservation, so it is admitted even with the budget fully
        // saturated.
        max_result_size: 1024,
        ..BatchLimits::default()
    });
    b.op(
        "list_activity",
        shamir_query_builder::wire::admin::list_activity(ListActivityReq {
            scope: ActivityScope::All,
            kind: ActivityKind::All,
            limit: Some(64),
            continuation: None,
        }),
    );
    DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "app".into(),
        batch: b.build(),
    }
}

/// R4b step 4 — one bounded per-shape statistics page for `app/main`.
fn shape_list_req() -> DbRequest {
    let mut b = Batch::new();
    b.op(
        "list_shape_stats",
        shamir_query_builder::wire::admin::list_shape_stats(ListShapeStatsReq {
            repo: "main".into(),
            limit: Some(64),
        }),
    );
    DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "app".into(),
        batch: b.build(),
    }
}

/// R4b step 4 — the distinctive shape traffic: an insert that interns the
/// two field names on [`SHAPE_TABLE`], then one read carrying the literal
/// and one carrying the `$param` name. Returns `(seed, literal, param)`.
async fn shape_traffic(handler: &ShamirDbHandler) -> (DbRequest, DbRequest, DbRequest) {
    let mut seed = Batch::new();
    let (resolver, scope) = repo_scope(handler.db()).await;
    seed.scopes([scope.clone()]);
    seed.try_insert(
        "shape_seed",
        shamir_query_builder::write::insert(SHAPE_TABLE).row(
            shamir_query_builder::write::doc()
                .set(SHAPE_FIELD, "seed")
                .expect("shape field")
                .set(SHAPE_FIELD_ALT, "seed")
                .expect("shape field alt"),
        ),
        resolver.as_ref(),
    )
    .expect("shape seed insert builder");
    let mut literal = Batch::new();
    literal.scopes([scope.clone()]);
    literal.query(
        "shape_literal",
        Query::from(SHAPE_TABLE)
            .with_scope(resolver.clone())
            .where_eq(SHAPE_FIELD, SHAPE_LITERAL)
            .build()
            .expect("shape literal query"),
    );
    let mut param = Batch::new();
    param.scopes([scope]);
    param.query(
        "shape_param",
        Query::from(SHAPE_TABLE)
            .with_scope(resolver.clone())
            .where_eq(SHAPE_FIELD_ALT, shamir_query_builder::val::param(0))
            .build()
            .expect("shape param query"),
    );
    (
        DbRequest::Execute {
            query_version: CURRENT_QUERY_LANG_VERSION,
            db: "app".into(),
            batch: seed.build(),
        },
        DbRequest::Execute {
            query_version: CURRENT_QUERY_LANG_VERSION,
            db: "app".into(),
            batch: literal.build(),
        },
        DbRequest::Execute {
            query_version: CURRENT_QUERY_LANG_VERSION,
            db: "app".into(),
            batch: param.build(),
        },
    )
}

/// Encode the request up front (bytes copied into the future) and drive
/// the public `handle` wire entry; returns (decoded, RAW response bytes).
fn call_raw<'a>(
    handler: &'a ShamirDbHandler,
    session: &'a Session,
    req: &DbRequest,
) -> Pin<Box<dyn Future<Output = (DbResponse, Vec<u8>)> + 'a>> {
    let bytes = wire_encode(req).expect("encode req");
    Box::pin(async move {
        let raw = handler
            .handle(session, &bytes, &ConnectionServices::without_push(0))
            .await
            .expect("handle request");
        let decoded: DbResponse = wire_decode(&raw).expect("decode DbResponse");
        (decoded, raw)
    })
}

fn forbidden_needles(session: &Session) -> Vec<Vec<u8>> {
    let sid = session.session_id;
    vec![
        CANARY.as_bytes().to_vec(),
        sid.to_vec(),
        sid[..8].to_vec(),
        hex::encode(&sid[..8]).into_bytes(),
        hex::encode_upper(&sid[..8]).into_bytes(),
    ]
}

fn assert_absent(label: &str, bytes: &[u8], needles: &[Vec<u8>]) {
    for (i, needle) in needles.iter().enumerate() {
        assert!(
            !bytes.windows(needle.len()).any(|w| w == needle.as_slice()),
            "{label}: activity bytes contain forbidden sequence #{i}"
        );
    }
}

// Existing server fixture convention: deep engine futures need a roomy stack.
fn on_big_stack<F, Fut>(body: F)
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: Future<Output = ()>,
{
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("test runtime")
                .block_on(body())
        })
        .expect("spawn test thread")
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
}

#[test]
fn activity_privacy_no_literals_or_credentials() {
    let dir = tempfile::tempdir().expect("create persistent fixture directory");
    let root = dir.path().to_path_buf();
    on_big_stack(move || async move {
        let (handler, session, store, budget) = tokio::time::timeout(CALL_TIMEOUT, fixture(&root))
            .await
            .expect("initialize fixture");

        // Hold the FULL 2048-byte cap: the canary write's reservation
        // cannot fit zero remaining bytes, and NOTHING budget-reserving
        // can proceed until the permit drops.
        let hog = tokio::time::timeout(CALL_TIMEOUT, budget.acquire(2048))
            .await
            .expect("reserve the whole byte budget");

        // Start the canary write; its 4096-byte reservation cannot fit the
        // remaining 0 (budget fully held), so it parks AT the budget
        // acquire — AFTER in-flight registration, i.e. deterministically
        // visible as WaitingBudget.
        let write_req = DbRequest::Execute {
            query_version: CURRENT_QUERY_LANG_VERSION,
            db: "app".into(),
            batch: canary_insert(
                &handler,
                BatchLimits {
                    max_result_size: 4096,
                    ..BatchLimits::default()
                },
            )
            .await,
        };
        let write_bytes = wire_encode(&write_req).expect("encode write");
        // Contrast control, taken BEFORE the bytes move into the future:
        // the WRITE REQUEST bytes do carry the canary — the scans below
        // are sensitive to exactly this sequence.
        assert!(
            write_bytes
                .windows(CANARY.len())
                .any(|w| w == CANARY.as_bytes()),
            "internal: canary control sequence missing from the write request"
        );
        let handler_ref = &handler;
        let session_ref = &*session;
        let mut write = Box::pin(async move {
            let raw = handler_ref
                .handle(
                    session_ref,
                    &write_bytes,
                    &ConnectionServices::without_push(0),
                )
                .await
                .expect("handle write");
            let decoded: DbResponse =
                shamir_query_types::wire::codec::wire_decode(&raw).expect("decode write response");
            decoded
        });
        // One explicit poll proves the write is parked (held), not done.
        poll_fn(|cx| {
            assert!(matches!(write.as_mut().poll(cx), Poll::Pending));
            Poll::Ready(())
        })
        .await;
        assert_eq!(
            handler.activity_requests.in_flight(),
            1,
            "the held write must be the single in-flight entry"
        );

        // The listing is issued by the SECOND stamped session (an admin,
        // `scope: All`) over its own `ConnectionServices` and makes NO
        // upfront budget reservation, so it proceeds while the budget is
        // FULLY saturated by the held write. Raw response bytes are
        // retained as the privacy witness. Bounded like every other
        // await in this test.
        let admin = store.insert(bob_admin_session().session_id, bob_admin_session());
        assert_ne!(admin.activity_handle(), 0, "admin session is stamped");
        let (listing, listing_raw) =
            tokio::time::timeout(CALL_TIMEOUT, call_raw(&handler, &admin, &list_req()))
                .await
                .expect("listing completes within the per-call timeout");
        let page = match listing {
            DbResponse::ActivityPage { page } => page,
            // Never print the non-matching response: it may echo request
            // material (literals) and this is a privacy test.
            _ => panic!("expected ActivityPage"),
        };

        // Positive live marker: exactly the held write is visible,
        // correlated to the minted session handle, in state WaitingBudget.
        let request_rows: Vec<&ActivityRow> = page
            .rows
            .iter()
            .filter(|r| matches!(r, ActivityRow::Request { .. }))
            .collect();
        assert_eq!(
            request_rows.len(),
            1,
            "exactly the held write must appear as a Request row"
        );
        if let ActivityRow::Request {
            request_exec_id: _,
            session_handle,
            user,
            op_kind,
            state,
            ..
        } = request_rows[0]
        {
            assert_eq!(*session_handle, Some(session.activity_handle()));
            assert_eq!(user, "alice");
            assert_eq!(op_kind, "write", "op kind is the static discriminant name");
            assert!(matches!(state, ActivityRequestState::WaitingBudget));
        }

        // Privacy byte scan: BOTH the raw wire response bytes AND the
        // re-encoded page/rows carry neither the canary literal nor
        // bearer material.
        let needles = forbidden_needles(&session);
        assert_absent("raw listing response", &listing_raw, &needles);
        let encoded = rmp_serde::to_vec_named(&page).expect("encode page");
        assert_absent("encoded page", &encoded, &needles);
        for row in &page.rows {
            let row_bytes = rmp_serde::to_vec_named(row).expect("encode row");
            assert_absent("encoded row", &row_bytes, &needles);
        }
        // Release the permit: the write proceeds and completes; the RAII
        // guard removes the in-flight entry and the mirror returns to zero.
        // The await is bounded — a stuck write fails the timeout instead
        // of hanging the test.
        drop(hog);
        let write_done = tokio::time::timeout(CALL_TIMEOUT, write)
            .await
            .expect("held write completes within the per-call timeout");
        match write_done {
            DbResponse::Batch { .. } => {}
            // Response bodies can echo query literals — never print them.
            _ => panic!("held write must complete as a Batch after permit release"),
        }
        assert_eq!(
            handler.activity_requests.in_flight(),
            0,
            "in-flight mirror must return to zero after completion"
        );

        // ---- R4b step 4: the shape-statistics half of this privacy test ----
        // The traffic below carries a distinctive TABLE name, two distinctive
        // FIELD names, a distinctive LITERAL and a distinctive `$param` name.
        // The serialized REQUESTS must carry them (the control below), while
        // the serialized `ShapeStatsPage` — which renders hash + counters
        // only — must carry none of them, nor either session's bearer sid.
        let (shape_seed, shape_literal, shape_param) = shape_traffic(&handler).await;
        let mut control = wire_encode(&shape_seed).expect("encode shape seed");
        control.extend(wire_encode(&shape_literal).expect("encode shape literal read"));
        control.extend(wire_encode(&shape_param).expect("encode shape param read"));
        // The numeric wire lowers field spellings to dictionary IDs, so the
        // request bytes carry the table name and the literal value; the
        // spellings are registered in the repo dictionary instead.
        for needle in [SHAPE_TABLE, SHAPE_LITERAL] {
            assert!(
                control
                    .windows(needle.len())
                    .any(|w| w == needle.as_bytes()),
                "internal: the shape traffic must carry its distinctive needle"
            );
        }
        let (seed_resp, _) =
            tokio::time::timeout(CALL_TIMEOUT, call_raw(&handler, &session, &shape_seed))
                .await
                .expect("shape seed completes within the per-call timeout");
        match seed_resp {
            DbResponse::Batch { .. } => {}
            // Response bodies can echo query literals — never print them.
            _ => panic!("the shape seed insert must complete as a Batch"),
        }
        let (literal_resp, _) =
            tokio::time::timeout(CALL_TIMEOUT, call_raw(&handler, &session, &shape_literal))
                .await
                .expect("shape literal read completes within the per-call timeout");
        match literal_resp {
            DbResponse::Batch { .. } => {}
            _ => panic!("the shape literal read must complete as a Batch"),
        }
        let (param_resp, _) =
            tokio::time::timeout(CALL_TIMEOUT, call_raw(&handler, &session, &shape_param))
                .await
                .expect("shape param read completes within the per-call timeout");
        match param_resp {
            // An unbound `$param` is a silent non-match in this engine; a
            // typed refusal would be acceptable too, because the shape is
            // folded and recorded BEFORE the read arm runs. This half only
            // asserts what the rendered PAGE carries.
            DbResponse::Batch { .. } | DbResponse::Error { .. } => {}
            _ => panic!("unexpected shape-param read response shape"),
        }

        let (shapes_resp, shapes_raw) =
            tokio::time::timeout(CALL_TIMEOUT, call_raw(&handler, &admin, &shape_list_req()))
                .await
                .expect("shape listing completes within the per-call timeout");
        let shapes_page = match shapes_resp {
            DbResponse::ShapeStatsPage { page } => page,
            // Never print the non-matching response: it may echo request
            // material (literals) and this is a privacy test.
            _ => panic!("expected ShapeStatsPage"),
        };
        assert!(
            !shapes_page.rows.is_empty(),
            "the traffic must have produced at least one shape row"
        );

        let mut shape_needles = forbidden_needles(&session);
        shape_needles.extend(forbidden_needles(&admin));
        for text in [
            SHAPE_TABLE,
            SHAPE_FIELD,
            SHAPE_FIELD_ALT,
            SHAPE_LITERAL,
            SHAPE_PARAM,
        ] {
            shape_needles.push(text.as_bytes().to_vec());
        }
        assert_absent("raw shape response", &shapes_raw, &shape_needles);
        let encoded_shape_page = rmp_serde::to_vec_named(&shapes_page).expect("encode shape page");
        assert_absent("encoded shape page", &encoded_shape_page, &shape_needles);
        for row in &shapes_page.rows {
            assert_eq!(
                row.shape_hex.len(),
                32,
                "a shape key is exactly 32 lowercase hex characters"
            );
            assert!(
                row.shape_hex
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
                "a shape key carries lowercase hex only"
            );
            let row_bytes = rmp_serde::to_vec_named(row).expect("encode shape row");
            assert_absent("encoded shape row", &row_bytes, &shape_needles);
        }
    });
}

#[test]
fn budget_parked_target_keeps_cancelled_error_at_tiny_result_cap() {
    let dir = tempfile::tempdir().expect("create persistent fixture directory");
    let root = dir.path().to_path_buf();
    on_big_stack(move || async move {
        let (handler, session, store, budget) = tokio::time::timeout(CALL_TIMEOUT, fixture(&root))
            .await
            .expect("initialize fixture");
        let hog = tokio::time::timeout(CALL_TIMEOUT, budget.acquire(2048))
            .await
            .expect("reserve the whole byte budget");
        let target_req = DbRequest::Execute {
            query_version: CURRENT_QUERY_LANG_VERSION,
            db: "app".into(),
            batch: canary_insert(
                &handler,
                BatchLimits {
                    max_result_size: 1,
                    ..BatchLimits::default()
                },
            )
            .await,
        };
        let mut target = call_raw(&handler, &session, &target_req);
        poll_fn(|cx| {
            assert!(target.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;

        let admin = store.insert(bob_admin_session().session_id, bob_admin_session());
        let (listing, _) =
            tokio::time::timeout(CALL_TIMEOUT, call_raw(&handler, &admin, &list_req()))
                .await
                .expect("list requests while the budget is held");
        let DbResponse::ActivityPage { page } = listing else {
            panic!("expected ActivityPage");
        };
        let id = page
            .rows
            .iter()
            .find_map(|row| match row {
                ActivityRow::Request {
                    request_exec_id,
                    state: ActivityRequestState::WaitingBudget,
                    session_handle: Some(handle),
                    ..
                } if *handle == session.activity_handle() => Some(*request_exec_id),
                _ => None,
            })
            .expect("target is parked on the byte budget");
        let mut batch = Batch::new();
        batch.limits(BatchLimits {
            max_result_size: 1,
            ..BatchLimits::default()
        });
        batch.op(
            "cancel_request",
            shamir_query_builder::wire::admin::cancel_request(id),
        );
        let cancel_req = DbRequest::Execute {
            query_version: CURRENT_QUERY_LANG_VERSION,
            db: "app".into(),
            batch: batch.build(),
        };
        let ((reply, raw), (outcome, _)) = tokio::time::timeout(CALL_TIMEOUT, async {
            tokio::join!(target, call_raw(&handler, &admin, &cancel_req))
        })
        .await
        .expect("cancel wakes the target before budget is released");
        assert!(matches!(
            outcome,
            DbResponse::CancelOutcome {
                outcome: CancelOutcome::Cancelled,
            }
        ));
        assert!(matches!(
            reply,
            DbResponse::Error { ref fault } if fault.code == shamir_query_types::wire::WireFaultCode::Cancelled
        ));
        assert!(
            raw.len() > 1,
            "the cancellation envelope exceeds the target cap"
        );
        assert_eq!(handler.activity_requests.in_flight(), 0);
        drop(hog);
    });
}

/// Live dictionary resolver and scope fence for `app/main`, built the
/// public write-admission way; touches every fixture field spelling the
/// tests lower through it.
async fn repo_scope(
    db: &ShamirDb,
) -> (
    std::rc::Rc<dyn shamir_query_builder::dict::FieldResolver>,
    shamir_query_types::read::ScopeTable,
) {
    let database = db.get_db("app").expect("db exists");
    let repo = database.get_repo("main").expect("repo exists");
    let permit = repo.write_domain().admit().await.expect("write admission");
    let fence = repo
        .dictionary_incarnation_admitted(&permit)
        .await
        .expect("dictionary fence");
    let mgr = repo.repo_interner().await.expect("repo interner");
    let interner = mgr.get().await.expect("interner");
    let mut dict = LocalFieldDictionary::new();
    for field in ["n", "note", SHAPE_FIELD, SHAPE_FIELD_ALT] {
        let key = interner
            .touch_ind(field)
            .expect("interner touch")
            .into_key();
        let id = FieldId::new(key.id()).expect("nonzero field id");
        dict.touch(field, id).expect("dictionary touch failed");
    }
    let scope = shamir_query_types::read::ScopeTable {
        repo: "main".to_string(),
        incarnation: fence.incarnation.to_vec(),
    };
    (std::rc::Rc::new(dict), scope)
}
