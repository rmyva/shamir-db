//! Phase B Stage 5 — wire-level end-to-end tests for interactive
//! (multi-call) transactions.  Drives `ShamirDbHandler::handle()` with
//! msgpack-encoded `DbRequest` variants and decodes the `DbResponse`.

use std::sync::Arc;

use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::dispatch::RequestHandler;
use shamir_connect::server::session::{Session, SessionPermissions};

use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::query::batch::BatchRequest;
use shamir_db::ShamirDb;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::doc;
use shamir_query_builder::write::upsert;
use shamir_query_builder::Query;
use shamir_query_types::read::OpSlot;
use shamir_server::db_handler::{DbRequest, DbResponse, ShamirDbHandler};

// ---------- fixtures (mirror tests/db_handler.rs) ----------

fn make_session_with_sid(sid: [u8; 32], roles: Vec<String>) -> Session {
    let mut s = Session::new(
        [0xAB; 16],
        "alice".into(),
        SessionPermissions::from_roles(roles),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0u8; 32],
        1_000_000,
    );
    s.session_id = sid;
    s
}

fn user_session_a() -> Session {
    make_session_with_sid([0x11; 32], vec!["read_write".into()])
}
fn user_session_b() -> Session {
    make_session_with_sid([0x22; 32], vec!["read_write".into()])
}

/// FK1 live dictionary resolver + scope fence for `(db, repo)` (the public
/// `write_domain().admit()` path, mirroring the cursor handler fixtures).
async fn repo_scope(
    shamir: &ShamirDb,
    db: &str,
    repo: &str,
    fields: &[&str],
) -> (
    std::rc::Rc<dyn shamir_query_builder::dict::FieldResolver>,
    shamir_query_types::read::ScopeTable,
) {
    use shamir_query_builder::dict::LocalFieldDictionary;
    use shamir_query_types::read::{FieldId, ScopeTable};

    let db_handle = shamir.get_db(db).expect("db exists");
    let repo_handle = db_handle.get_repo(repo).expect("repo exists");
    let permit = repo_handle
        .write_domain()
        .admit()
        .await
        .expect("write admission");
    let fence = repo_handle
        .dictionary_incarnation_admitted(&permit)
        .await
        .expect("dictionary fence");
    let mgr = repo_handle.repo_interner().await.expect("repo interner");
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
        std::rc::Rc::new(dict),
        ScopeTable {
            repo: repo.to_string(),
            incarnation: fence.incarnation.to_vec(),
        },
    )
}

async fn make_db_with_table(db: &str, repo: &str, table: &str) -> Arc<ShamirDb> {
    let shamir = ShamirDb::init_memory().await.expect("init shamir");
    shamir.create_db(db).await.expect("create_db");
    let cfg = RepoConfig::new(repo, BoxRepoFactory::in_memory()).add_table(TableConfig::new(table));
    shamir.add_repo(db, cfg).await.expect("add repo");
    // G.4c: new objects default to enforced (0o700, System). These tests run
    // interactive tx ops as a non-superuser user session (Actor::User), so
    // open the db + repo + table so the user can traverse and read/write.
    // The tests are about tx semantics, not access control.
    let open = shamir_types::access::ResourceMeta::open();
    shamir
        .set_resource_meta(&shamir_types::access::ResourcePath::database(db), &open)
        .await
        .unwrap();
    shamir
        .set_resource_meta(&shamir_types::access::ResourcePath::store(db, repo), &open)
        .await
        .unwrap();
    shamir
        .set_resource_meta(
            &shamir_types::access::ResourcePath::table(db, repo, table),
            &open,
        )
        .await
        .unwrap();
    Arc::new(shamir)
}

fn encode(req: &DbRequest) -> Vec<u8> {
    shamir_query_types::wire::codec::wire_encode(req).expect("encode req")
}
fn decode(bytes: &[u8]) -> DbResponse {
    shamir_query_types::wire::codec::wire_decode(bytes).expect("decode response")
}
fn tx_begin(db: &str, repo: &str) -> DbRequest {
    DbRequest::TxBegin {
        query_version: shamir_server::version::CURRENT_QUERY_LANG_VERSION,
        db: db.into(),
        repo: repo.into(),
        isolation: None,
    }
}

fn tx_execute_built(db: &str, tx_handle: u64, batch: BatchRequest) -> DbRequest {
    DbRequest::TxExecute {
        query_version: shamir_server::version::CURRENT_QUERY_LANG_VERSION,
        db: db.into(),
        tx_handle,
        batch,
    }
}

fn execute_built(db: &str, batch: BatchRequest) -> DbRequest {
    DbRequest::Execute {
        query_version: shamir_server::version::CURRENT_QUERY_LANG_VERSION,
        db: db.to_string(),
        batch,
    }
}

// ---------- 1. happy path: BEGIN → EXECUTE(write) → EXECUTE(read RYOW) → COMMIT → fresh Execute ----------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interactive_tx_happy_path_wire() {
    let shamir = make_db_with_table("app", "main", "items").await;
    let (dict, scope) = repo_scope(&shamir, "app", "main", &["id", "qty"]).await;
    let handler = ShamirDbHandler::new(shamir);
    let s = user_session_a();

    // BEGIN
    let res = decode(
        &handler
            .handle(
                &s,
                &encode(&tx_begin("app", "main")),
                &ConnectionServices::without_push(0),
            )
            .await
            .unwrap(),
    );
    let tx_handle = match res {
        DbResponse::TxOpened {
            tx_handle,
            isolation,
            ..
        } => {
            assert_eq!(isolation, "snapshot");
            tx_handle
        }
        other => panic!("expected TxOpened, got {:?}", other),
    };

    // EXECUTE(write) — two rows via `set`.
    let mut wb = Batch::new();
    wb.id(1);
    wb.scopes([scope.clone()]);
    wb.return_only(std::iter::empty::<String>());
    wb.try_upsert(
        "s1",
        upsert("items")
            .scoped(dict.clone())
            .key(doc! { "id" => "a" })
            .value(doc! { "id" => "a", "qty" => 3 }),
    )
    .unwrap();
    wb.try_upsert(
        "s2",
        upsert("items")
            .scoped(dict.clone())
            .key(doc! { "id" => "b" })
            .value(doc! { "id" => "b", "qty" => 5 }),
    )
    .unwrap();
    let wres = decode(
        &handler
            .handle(
                &s,
                &encode(&tx_execute_built("app", tx_handle, wb.build())),
                &ConnectionServices::without_push(0),
            )
            .await
            .unwrap(),
    );
    let wresp = match wres {
        DbResponse::TxBatch { response } => response,
        other => panic!("expected TxBatch, got {:?}", other),
    };
    assert!(
        wresp.transaction.is_none(),
        "open tx → no TransactionInfo per call"
    );

    // EXECUTE(read inside open tx) — FG-3: streaming scans now overlay the
    // tx's own write_set (read-your-own-writes), so the two rows staged by
    // the write batch above (not yet committed) ARE visible to a read in the
    // SAME open tx. This flips the old C8 "KNOWN LIMITATION" pin — see
    // `stream_tx_tests.rs`'s `list_stream_tx_sees_staged_insert`.
    let mut rb = Batch::new();
    rb.id(2);
    rb.scopes([scope.clone()]);
    rb.query(
        "top",
        Query::from("items")
            .with_scope(dict.clone())
            .order_by_desc("qty")
            .build()
            .expect("query build"),
    );
    let rres = decode(
        &handler
            .handle(
                &s,
                &encode(&tx_execute_built("app", tx_handle, rb.build())),
                &ConnectionServices::without_push(0),
            )
            .await
            .unwrap(),
    );
    let rresp = match rres {
        DbResponse::TxBatch { response } => response,
        other => panic!("expected TxBatch on read, got {:?}", other),
    };
    let rows = &rresp.results.get(&OpSlot(0)).expect("top result").records;
    assert_eq!(
        rows.len(),
        2,
        "FG-3: streaming scan overlays write_set — staged-but-uncommitted rows are visible \
         to a read in the SAME open tx (read-your-own-writes)"
    );

    // COMMIT
    let cres = decode(
        &handler
            .handle(
                &s,
                &encode(&DbRequest::TxCommit {
                    query_version: shamir_server::version::CURRENT_QUERY_LANG_VERSION,
                    visibility_wait: None,
                    db: "app".into(),
                    tx_handle,
                }),
                &ConnectionServices::without_push(0),
            )
            .await
            .unwrap(),
    );
    match cres {
        DbResponse::TxCommitted { transaction } => {
            assert!(transaction.is_committed(), "commit must report committed");
        }
        other => panic!("expected TxCommitted, got {:?}", other),
    }

    // FRESH non-tx Execute — committed rows must be visible.
    let mut vb = Batch::new();
    vb.id(3);
    vb.scopes([scope.clone()]);
    vb.query("all", Query::from("items").build().expect("query build"));
    let vres = decode(
        &handler
            .handle(
                &s,
                &encode(&execute_built("app", vb.build())),
                &ConnectionServices::without_push(0),
            )
            .await
            .unwrap(),
    );
    let vresp = match vres {
        DbResponse::Batch { response } => response,
        other => panic!("expected Batch from fresh Execute, got {:?}", other),
    };
    let all = &vresp.results.get(&OpSlot(0)).expect("all result").records;
    assert_eq!(all.len(), 2, "committed rows visible from non-tx Execute");
}

// ---------- 2. ROLLBACK path: writes discarded ----------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interactive_tx_rollback_discards_writes() {
    let shamir = make_db_with_table("app", "main", "items").await;
    let (dict, scope) = repo_scope(&shamir, "app", "main", &["id", "qty"]).await;
    let handler = ShamirDbHandler::new(shamir);
    let s = user_session_a();

    let tx_handle = match decode(
        &handler
            .handle(
                &s,
                &encode(&tx_begin("app", "main")),
                &ConnectionServices::without_push(0),
            )
            .await
            .unwrap(),
    ) {
        DbResponse::TxOpened { tx_handle, .. } => tx_handle,
        other => panic!("expected TxOpened, got {:?}", other),
    };

    let mut wb = Batch::new();
    wb.id(1);
    wb.scopes([scope.clone()]);
    wb.return_only(std::iter::empty::<String>());
    wb.try_upsert(
        "s1",
        upsert("items")
            .scoped(dict.clone())
            .key(doc! { "id" => "x" })
            .value(doc! { "id" => "x", "qty" => 9 }),
    )
    .unwrap();
    let _ = handler
        .handle(
            &s,
            &encode(&tx_execute_built("app", tx_handle, wb.build())),
            &ConnectionServices::without_push(0),
        )
        .await
        .unwrap();

    let rb = decode(
        &handler
            .handle(
                &s,
                &encode(&DbRequest::TxRollback {
                    db: "app".into(),
                    tx_handle,
                }),
                &ConnectionServices::without_push(0),
            )
            .await
            .unwrap(),
    );
    match rb {
        DbResponse::TxRolledBack { tx_handle: h } => assert_eq!(h, tx_handle),
        other => panic!("expected TxRolledBack, got {:?}", other),
    }

    let mut vb = Batch::new();
    vb.id(3);
    vb.scopes([scope.clone()]);
    vb.query("all", Query::from("items").build().expect("query build"));
    let vres = decode(
        &handler
            .handle(
                &s,
                &encode(&execute_built("app", vb.build())),
                &ConnectionServices::without_push(0),
            )
            .await
            .unwrap(),
    );
    match vres {
        DbResponse::Batch { response } => {
            assert_eq!(
                response.results.get(&OpSlot(0)).unwrap().records.len(),
                0,
                "rollback discarded"
            );
        }
        other => panic!("expected Batch, got {:?}", other),
    }
}

// ---------- 3. Ownership rejection: foreign session is denied ----------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interactive_tx_foreign_session_rejected_wire() {
    let shamir = make_db_with_table("app", "main", "items").await;
    let (dict, scope) = repo_scope(&shamir, "app", "main", &["id", "qty"]).await;
    let handler = ShamirDbHandler::new(shamir);
    let sa = user_session_a();
    let sb = user_session_b();

    // Session A opens the tx.
    let tx_handle = match decode(
        &handler
            .handle(
                &sa,
                &encode(&tx_begin("app", "main")),
                &ConnectionServices::without_push(0),
            )
            .await
            .unwrap(),
    ) {
        DbResponse::TxOpened { tx_handle, .. } => tx_handle,
        other => panic!("expected TxOpened, got {:?}", other),
    };

    // Session B attempts TxExecute on A's handle → tx_forbidden.
    let mut wb = Batch::new();
    wb.id(1);
    wb.scopes([scope.clone()]);
    wb.return_only(std::iter::empty::<String>());
    wb.try_upsert(
        "s",
        upsert("items")
            .scoped(dict.clone())
            .key(doc! { "id" => "a" })
            .value(doc! { "id" => "a", "qty" => 1 }),
    )
    .unwrap();
    let res = decode(
        &handler
            .handle(
                &sb,
                &encode(&tx_execute_built("app", tx_handle, wb.build())),
                &ConnectionServices::without_push(0),
            )
            .await
            .unwrap(),
    );
    match res {
        DbResponse::Error { fault } => {
            let (code, _message) = shamir_server::db_handler::db_fault_parts(&fault);
            assert_eq!(code, "access_denied")
        }
        other => panic!("expected tx_forbidden Error, got {:?}", other),
    }

    // Session B attempts TxCommit on A's handle → tx_forbidden.
    let res2 = decode(
        &handler
            .handle(
                &sb,
                &encode(&DbRequest::TxCommit {
                    query_version: shamir_server::version::CURRENT_QUERY_LANG_VERSION,
                    visibility_wait: None,
                    db: "app".into(),
                    tx_handle,
                }),
                &ConnectionServices::without_push(0),
            )
            .await
            .unwrap(),
    );
    match res2 {
        DbResponse::Error { fault } => {
            let (code, _message) = shamir_server::db_handler::db_fault_parts(&fault);
            assert_eq!(code, "access_denied")
        }
        other => panic!("expected tx_forbidden on TxCommit, got {:?}", other),
    }

    // Unknown handle from A → tx_not_found.
    let mut xb = Batch::new();
    xb.id(2);
    xb.scopes([scope.clone()]);
    xb.query("q", Query::from("items").build().expect("query build"));
    let res3 = decode(
        &handler
            .handle(
                &sa,
                &encode(&tx_execute_built("app", 999_999_999, xb.build())),
                &ConnectionServices::without_push(0),
            )
            .await
            .unwrap(),
    );
    match res3 {
        DbResponse::Error { fault } => {
            let (code, _) = shamir_server::db_handler::db_fault_parts(&fault);
            assert_eq!(code, "tx_not_found")
        }
        other => panic!("expected tx_not_found, got {:?}", other),
    }

    // Tidy: roll back A's handle so the registry is empty at test exit.
    let _ = handler
        .handle(
            &sa,
            &encode(&DbRequest::TxRollback {
                db: "app".into(),
                tx_handle,
            }),
            &ConnectionServices::without_push(0),
        )
        .await
        .unwrap();
}
