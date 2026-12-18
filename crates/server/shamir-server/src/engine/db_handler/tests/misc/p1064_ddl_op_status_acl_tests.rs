//! #1064 (P0 SECURITY) — `DbRequest::GetDdlOpStatus` must be authorized.
//!
//! Before this fix, `ShamirDbHandler::get_ddl_op_status` ran with NO
//! authorization at all — any authenticated client that knew (or guessed,
//! or found in a log/metric/bug-report) a valid `op_id` could poll another
//! actor's DDL status, including `Failed.detail` internal error text, and
//! use the found/not-found distinction as a db/repo/table existence oracle.
//!
//! Mirrors `cursor_handler_tests.rs`'s harness style (wire-level
//! `RequestHandler::handle` round trip, real in-memory `ShamirDb`).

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

use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_types::admin::ResourceRef;
use shamir_query_types::read::OpSlot;
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::{DbRequest, DbResponse};
use shamir_types::types::record_id::RecordId;

use crate::db_handler::handler::ShamirDbHandler;

const ALICE_SID: [u8; 32] = [0xAA; 32];
const BOB_SID: [u8; 32] = [0xBB; 32];
/// Generous per-call bound (hang detector; slow Windows runner).
const CALL_TIMEOUT: Duration = Duration::from_secs(120);

/// Owner of `app.main.items` and its index -- authorized to poll DDL status
/// on it.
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

/// A different, unrelated, non-superuser actor -- NOT granted any access to
/// `app.main.items`.
fn bob_session() -> Session {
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
/// owned by alice, with a regular index already created and then dropped --
/// minting a REAL `op_id` via `execute_as` directly (server-internal, same
/// as how `cursor_handler_tests.rs::build_handler_with_rows` seeds rows;
/// bypasses the wire-level HMAC/coarse-admin-gate concerns that are
/// orthogonal to what THIS test authorizes: the poll, not the DDL op
/// itself). Returns the handler and the minted `op_id` string.
async fn build_handler_with_dropped_index() -> (ShamirDbHandler, String) {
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

    let table = shamir
        .get_db("app")
        .expect("db exists")
        .get_table("main", "items")
        .await
        .expect("table exists");
    tokio::time::timeout(CALL_TIMEOUT, table.create_index("idx_city", &["city"]))
        .await
        .expect("create index must complete within the 120s bound")
        .expect("create index");

    let mut b = Batch::new();
    b.id(1);
    b.drop_index(
        "d",
        ddl::drop_index("idx_city", "items")
            .repo("main")
            .hmac("direct-db-test")
            .build()
            .expect("build drop index"),
    );
    let batch = b.build();
    let resp = tokio::time::timeout(CALL_TIMEOUT, shamir.execute_as(owner, "app", &batch))
        .await
        .expect("drop index must complete within the 120s bound")
        .expect("drop index");
    let op_id = resp.results[&OpSlot(0)]
        .op_id
        .as_ref()
        .expect("DROP INDEX must mint an op_id")
        .to_string();

    (ShamirDbHandler::new(Arc::new(shamir)), op_id)
}

async fn send(handler: &ShamirDbHandler, session: &Session, req: DbRequest) -> DbResponse {
    let bytes = wire_encode(&req).expect("encode request");
    let conn = ConnectionServices::without_push(0);
    let resp_bytes = tokio::time::timeout(CALL_TIMEOUT, handler.handle(session, &bytes, &conn))
        .await
        .expect("handle must complete within the 120s bound")
        .expect("handle must not error at the protocol level");
    wire_decode(&resp_bytes).expect("decode response")
}

fn get_ddl_op_status_req(op_id: &str) -> DbRequest {
    DbRequest::GetDdlOpStatus {
        db: "app".to_string(),
        repo: "main".to_string(),
        table: "items".to_string(),
        op_id: op_id.to_string(),
    }
}

/// A poll naming an ABSENT table answers the SAME typed `unknown_table` a
/// table-Read ACL denial answers (read-refusal parity: the status poll must
/// not reveal whether the table exists).
#[tokio::test]
async fn rv_db_48da8907_missing_table_status_uses_unknown_table_code() {
    let (handler, _) = build_handler_with_dropped_index().await;
    let alice = alice_session();
    let response = send(
        &handler,
        &alice,
        DbRequest::GetDdlOpStatus {
            db: "app".into(),
            repo: "main".into(),
            table: "missing".into(),
            op_id: RecordId::system("never_existed").to_string(),
        },
    )
    .await;
    assert!(
        matches!(response, DbResponse::Error { ref fault } if fault.code == shamir_query_types::wire::WireFaultCode::InvalidRequest)
    );
}

/// An actor with NO access to the table must NOT be able to poll a REAL,
/// correct `op_id` for that table's DDL status -- this is the exact defect
/// #1064 fixes.
#[tokio::test]
async fn get_ddl_op_status_denies_unauthorized_actor_with_correct_op_id() {
    let (handler, op_id) = build_handler_with_dropped_index().await;
    let bob = bob_session();

    let resp = send(&handler, &bob, get_ddl_op_status_req(&op_id)).await;

    match resp {
        DbResponse::Error { fault } => {
            let (code, _message) = crate::db_handler::db_fault_parts(&fault);
            assert_eq!(
                code, "access_denied",
                "bob has no grant on app.main.items -- must be denied, not served a status"
            );
            // The type-level guarantee IS the no-leak proof: `DbResponse::Error`
            // carries no `DdlOpStatus` payload at all (unlike the success
            // variant, `DbResponse::DdlOpStatus { status }`) -- there is no
            // `Failed.detail` (or any other status field) reachable from this
            // branch for a denied caller, structurally, not just by convention.
        }
        other => panic!("expected access_denied, got {other:?}"),
    }
}

/// The SAME unauthorized actor polling a well-formed but NON-EXISTENT
/// op_id must get the EXACT SAME error shape (code) as polling the real
/// one -- proving the response does not function as an existence oracle
/// for an unauthorized caller.
#[tokio::test]
async fn get_ddl_op_status_unauthorized_response_indistinguishable_from_unknown_op_id() {
    let (handler, real_op_id) = build_handler_with_dropped_index().await;
    let bob = bob_session();

    let real_resp = send(&handler, &bob, get_ddl_op_status_req(&real_op_id)).await;

    // A well-formed (valid RecordId string shape) but never-minted op_id.
    let fake_op_id = shamir_types::types::record_id::RecordId::system("never_existed").to_string();
    let fake_resp = send(&handler, &bob, get_ddl_op_status_req(&fake_op_id)).await;

    let real_code = match &real_resp {
        DbResponse::Error { fault } => {
            let (code, _message) = crate::db_handler::db_fault_parts(fault);
            code.clone()
        }
        other => panic!("expected access_denied for the real op_id, got {other:?}"),
    };
    let fake_code = match &fake_resp {
        DbResponse::Error { fault } => {
            let (code, _) = crate::db_handler::db_fault_parts(fault);
            code.clone()
        }
        other => panic!("expected access_denied for the fake op_id, got {other:?}"),
    };

    assert_eq!(
        real_code, fake_code,
        "an unauthorized actor's response code must be identical whether the \
         op_id is real or fake -- otherwise the response is an existence oracle"
    );
    assert_eq!(
        real_code, "access_denied",
        "both must be denied at the authorization gate, before op_id resolution"
    );
}

/// Close `app.main.items` to every non-admin actor (including its owner) by
/// chmodding the table itself; the Database/Store ancestors stay readable.
async fn close_items_table(handler: &ShamirDbHandler) {
    let mut batch = Batch::new();
    batch.chmod(
        "table",
        ddl::chmod(
            ResourceRef::Table {
                table: ["app".into(), "main".into(), "items".into()],
            },
            0o000,
        )
        .hmac("p1064-ddl-status-invalid-op-id-parity")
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
    .expect("admin chmod must complete within the 120s bound")
    .expect("admin chmod must succeed");
}

/// PAIR: an INVALID `op_id` against an existing-but-CLOSED table and against
/// an ABSENT table must produce the SAME fixed refusal. Availability is
/// decided BEFORE the id is parsed, so `validation` can never distinguish the
/// two; the parent survives, so the code is `unknown_table`.
#[tokio::test]
async fn invalid_op_id_refusal_is_identical_for_closed_and_absent_tables() {
    let (handler, _) = build_handler_with_dropped_index().await;
    let alice = alice_session();
    close_items_table(&handler).await;
    let invalid = "not-a-record-id";

    let closed = send(
        &handler,
        &alice,
        DbRequest::GetDdlOpStatus {
            db: "app".into(),
            repo: "main".into(),
            table: "items".into(),
            op_id: invalid.into(),
        },
    )
    .await;
    let absent = send(
        &handler,
        &alice,
        DbRequest::GetDdlOpStatus {
            db: "app".into(),
            repo: "main".into(),
            table: "missing".into(),
            op_id: invalid.into(),
        },
    )
    .await;

    let (closed_code, closed_message) = match closed {
        DbResponse::Error { fault } => {
            let (code, message) = crate::db_handler::db_fault_parts(&fault);
            (code, message)
        }
        other => panic!("expected the fixed refusal for the closed table, got {other:?}"),
    };
    let (absent_code, absent_message) = match absent {
        DbResponse::Error { fault } => {
            let (code, message) = crate::db_handler::db_fault_parts(&fault);
            (code, message)
        }
        other => panic!("expected the fixed refusal for the absent table, got {other:?}"),
    };

    assert_eq!(
        (closed_code.clone(), closed_message.clone()),
        (absent_code.clone(), absent_message.clone()),
        "an invalid op_id must not reveal whether the table exists"
    );
    assert_eq!(closed_code, "invalid_request");
    assert_eq!(closed_message, "table is unavailable");
}

/// Regression guard: the actual owner (authorized) can still poll DDL
/// status normally after the fix -- the gate must not have broken the
/// legitimate path.
#[tokio::test]
async fn get_ddl_op_status_allows_authorized_owner() {
    let (handler, op_id) = build_handler_with_dropped_index().await;
    let alice = alice_session();

    let resp = send(&handler, &alice, get_ddl_op_status_req(&op_id)).await;

    match resp {
        DbResponse::DdlOpStatus { status } => {
            assert!(
                status.is_some(),
                "alice (owner) must see the real DDL status for her own op_id"
            );
        }
        other => panic!("expected DdlOpStatus, got {other:?}"),
    }
}
