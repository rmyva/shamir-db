//! Shomer DAC wire enforcement and per-tx staging byte budget (`tx_too_large`).

use shamir_query_builder::batch::Batch;
use shamir_query_builder::doc;
use shamir_query_builder::filter::lte as filter_lte;
use shamir_query_builder::write::{delete, insert, update, upsert};
use shamir_query_builder::Query;
use shamir_query_types::read::OpSlot;

use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::dispatch::RequestHandler;
use shamir_connect::server::session::{Session, SessionPermissions};
use shamir_server::db_handler::{DbRequest, DbResponse, ShamirDbHandler, TxLimitsCap};
use shamir_server::version::CURRENT_QUERY_LANG_VERSION;

use super::common::{
    decode, encode, execute_built, make_db_with_table, repo_scope, root_session, user_session,
};

/// Build a non-superuser session with a specific username.
///
/// `principal64(session.user_id)` projects the session's directory-minted
/// 16-byte user_id (`[0xCC; 16]` here) into a stable u64, which must differ
/// from the resource owner id set via `set_resource_meta` for the deny path
/// to trigger.
fn named_user_session(username: &str) -> Session {
    Session::new(
        [0xCC; 16],
        username.into(),
        SessionPermissions::from_roles(vec!["read_write".into()]),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0u8; 32],
        1_000_000,
    )
}

/// Shomer DAC end-to-end through the handler wire path.
///
/// Proves that `session_actor` → `ShamirDb::execute_as` → `authorize_access`
/// → `permits` is live on the `ShamirDbHandler::execute` entry point:
///
///   1. Seed a table as System (superuser session).
///   2. `set_resource_meta` to owner=User(1), mode=0o700 (owner-only).
///   3. A non-superuser session whose `principal64(user_id)` != 1 is DENIED.
///   4. A superuser session (Actor::Admin) is ALLOWED.
///
/// If `session_actor` were removed (always System) or `execute_as` skipped
/// the `authorize_access` call, assertion (3) would fail.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shomer_dac_denies_non_owner_through_handler_wire() {
    use shamir_db::access::{Actor, ResourceMeta, ResourcePath};

    let shamir = make_db_with_table("acl", "main", "secret").await;

    // Seed a row so Read has something to return on the allow path.
    let (resolver, scope) = repo_scope(&shamir, "acl", "main", &["id", "data"]).await;
    let mut b = Batch::new();
    b.id(1);
    b.scopes([scope.clone()]);
    b.return_only(std::iter::empty::<String>());
    b.try_upsert(
        "s",
        upsert("secret")
            .scoped(resolver.clone())
            .key(doc! { "id" => 1 })
            .value(doc! { "id" => 1, "data" => "classified" }),
    )
    .unwrap();
    shamir.execute("acl", &b.build()).await.expect("seed");

    // Restrict the table: owner=User(1), mode=0o700 (owner rwx, nobody else).
    shamir
        .set_resource_meta(
            &ResourcePath::table("acl", "main", "secret"),
            &ResourceMeta {
                owner: Actor::User(1),
                group: None,
                mode: 0o700,
            },
        )
        .await
        .expect("set_resource_meta");

    let handler = ShamirDbHandler::new(shamir);

    // --- Non-owner, non-superuser session → DENIED ---
    // "eve" projects (via principal64 over her session's directory-minted
    // user_id bytes [0xCC;16]) to a principal id that is NOT 1.
    let eve = named_user_session("eve");
    assert_ne!(
        shamir_types::access::principal64(eve.user_id),
        1,
        "eve's principal64 must differ from owner 1"
    );

    let mut b = Batch::new();
    b.id(2);
    b.scopes([scope]);
    b.try_query("r", Query::from("secret").with_scope(resolver))
        .expect("query registers");
    let read = execute_built("acl", b.build());
    let res = decode(
        &handler
            .handle(&eve, &encode(&read), &ConnectionServices::without_push(0))
            .await
            .unwrap(),
    );
    match res {
        DbResponse::Error { fault } => {
            let (code, message) = shamir_server::db_handler::db_fault_parts(&fault);
            // db/store are open here and only the TABLE is closed: the
            // refusal carries the SAME `unknown_table` code and text an
            // absent table answers (read-refusal parity: no existence
            // oracle).
            assert_eq!(
                code, "unknown_table",
                "non-owner should be denied; got code={code}, msg={message}"
            );
        }
        other => panic!("expected unknown_table error for eve, got {:?}", other),
    }

    // --- Superuser session (Actor::System) → ALLOWED ---
    let su = root_session();
    let res = decode(
        &handler
            .handle(&su, &encode(&read), &ConnectionServices::without_push(0))
            .await
            .unwrap(),
    );
    match res {
        DbResponse::Batch { response } => {
            let rows = &response.results.get(&OpSlot(0)).expect("r result").records;
            assert_eq!(rows.len(), 1, "superuser should see the seeded row");
        }
        other => panic!("expected Batch for superuser, got {:?}", other),
    }
}

// --------------------------------------------------------------------------
// Phase B Stage 8 — per-tx staging byte budget (`tx_too_large` abort).
// --------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tx_too_large_aborts_and_removes_handle() {
    let shamir = make_db_with_table("prod", "main", "items").await;
    // Tiny cap (32 bytes) — a single insert of a non-trivial row blows past it.
    let handler =
        ShamirDbHandler::new(shamir.clone()).with_tx_limits(TxLimitsCap { max_tx_bytes: 32 });
    let session = user_session();

    // BEGIN
    let begin = DbRequest::TxBegin {
        query_version: shamir_server::version::CURRENT_QUERY_LANG_VERSION,
        db: "prod".into(),
        repo: "main".into(),
        isolation: None,
    };
    let opened = decode(
        &handler
            .handle(
                &session,
                &encode(&begin),
                &ConnectionServices::without_push(0),
            )
            .await
            .unwrap(),
    );
    let tx_handle = match opened {
        DbResponse::TxOpened { tx_handle, .. } => tx_handle,
        other => panic!("expected TxOpened, got {:?}", other),
    };

    // EXECUTE — insert one row (well above 32 bytes once MessagePack-encoded).
    let (resolver, scope) = repo_scope(&shamir, "prod", "main", &["name", "tag"]).await;
    let mut b = Batch::new();
    b.id(3);
    b.scopes([scope]);
    let op = insert("items")
        .row(doc! {
            "name" => "Alice the Great",
            "tag" => "padding-to-blow-past-32-bytes",
        })
        .build(resolver.as_ref())
        .expect("insert builder");
    b.insert("ins", op);
    let body = b.build();
    let exec = DbRequest::TxExecute {
        query_version: shamir_server::version::CURRENT_QUERY_LANG_VERSION,
        db: "prod".into(),
        tx_handle,
        batch: body,
    };
    let res = decode(
        &handler
            .handle(
                &session,
                &encode(&exec),
                &ConnectionServices::without_push(0),
            )
            .await
            .unwrap(),
    );
    match res {
        DbResponse::Error { fault } => {
            let (code, message) = shamir_server::db_handler::db_fault_parts(&fault);
            assert_eq!(
                code, "tx_too_large",
                "expected tx_too_large, got {:?}",
                message
            );
        }
        other => panic!("expected tx_too_large Error, got {:?}", other),
    }

    // Verify the handle is gone — a follow-up COMMIT on it should now
    // surface `tx_not_found`, proving the abort removed it from the registry.
    let commit = DbRequest::TxCommit {
        query_version: shamir_server::version::CURRENT_QUERY_LANG_VERSION,
        visibility_wait: None,
        db: "prod".into(),
        tx_handle,
    };
    let after = decode(
        &handler
            .handle(
                &session,
                &encode(&commit),
                &ConnectionServices::without_push(0),
            )
            .await
            .unwrap(),
    );
    match after {
        DbResponse::Error { fault } => {
            let (code, _message) = shamir_server::db_handler::db_fault_parts(&fault);
            assert_eq!(code, "tx_not_found")
        }
        other => panic!("expected tx_not_found after abort, got {:?}", other),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tx_under_cap_passes_through() {
    let shamir = make_db_with_table("prod", "main", "items").await;
    // Generous cap — same insert as above must succeed.
    let handler = ShamirDbHandler::new(shamir.clone()).with_tx_limits(TxLimitsCap {
        max_tx_bytes: 64 * 1024 * 1024,
    });
    let session = user_session();

    let begin = DbRequest::TxBegin {
        query_version: shamir_server::version::CURRENT_QUERY_LANG_VERSION,
        db: "prod".into(),
        repo: "main".into(),
        isolation: None,
    };
    let tx_handle = match decode(
        &handler
            .handle(
                &session,
                &encode(&begin),
                &ConnectionServices::without_push(0),
            )
            .await
            .unwrap(),
    ) {
        DbResponse::TxOpened { tx_handle, .. } => tx_handle,
        other => panic!("expected TxOpened, got {:?}", other),
    };
    let (resolver, scope) = repo_scope(&shamir, "prod", "main", &["name"]).await;
    let mut b = Batch::new();
    b.id(4);
    b.scopes([scope]);
    let op = insert("items")
        .row(doc! { "name" => "Alice" })
        .build(resolver.as_ref())
        .expect("insert builder");
    b.insert("ins", op);
    let body = b.build();
    let res = decode(
        &handler
            .handle(
                &session,
                &encode(&DbRequest::TxExecute {
                    query_version: shamir_server::version::CURRENT_QUERY_LANG_VERSION,
                    db: "prod".into(),
                    tx_handle,
                    batch: body,
                }),
                &ConnectionServices::without_push(0),
            )
            .await
            .unwrap(),
    );
    assert!(matches!(res, DbResponse::TxBatch { .. }), "got {:?}", res);
}

// --------------------------------------------------------------------------
// Interactive-tx byte budget reaching the CONDITIONAL write path
// (`tx.set_staged_limit` → engine `RowBudget` charges the rows a
// by-condition UPDATE / DELETE collects, refusing mid-scan with
// `tx_too_large` before the whole batch is staged).
// --------------------------------------------------------------------------

/// Seed `n` rows `{ id: i, data: <~170-byte value> }`.
///
/// Byte arithmetic (the discriminating shape): each OLD row encodes to
/// ~190 B (id + ~170 B `data` + overhead), so a by-condition write matching
/// all `n` rows charges `n × ~190 B` of collected-old bytes against the
/// budget (12 × ~190 ≈ 2280 B ≫ 512), while what the write STAGES is tiny
/// (UPDATE: 16-byte key + ~20 B new row ≈ 36 B ⇒ 12 × ~36 ≈ 432 B < 512;
/// DELETE: 16-byte key only ⇒ 12 × 16 = 192 B < 512). So on the old code
/// (no budget on the conditional write) the batch is accepted by the
/// end-of-batch staged-size check, and the early budget refusal can only
/// come from the `RowBudget` charge.
async fn seed_padded_rows(shamir: &shamir_db::ShamirDb, db: &str, repo: &str, table: &str, n: i64) {
    let (resolver, scope) = repo_scope(shamir, db, repo, &["id", "data"]).await;
    let mut b = Batch::new();
    b.scopes([scope]);
    for i in 0..n {
        let op = insert(table)
            .row(doc! {
                "id" => i,
                "data" => format!("pad-{i:04}-{}", "x".repeat(160)),
            })
            .build(resolver.as_ref())
            .expect("seed insert builder");
        b.insert(format!("s{i}"), op);
    }
    shamir.execute(db, &b.build()).await.expect("seed rows");
}

/// BEGIN an interactive transaction, returning its handle.
async fn tx_begin(handler: &ShamirDbHandler, session: &Session, db: &str) -> u64 {
    let opened = decode(
        &handler
            .handle(
                session,
                &encode(&DbRequest::TxBegin {
                    query_version: CURRENT_QUERY_LANG_VERSION,
                    db: db.into(),
                    repo: "main".into(),
                    isolation: None,
                }),
                &ConnectionServices::without_push(0),
            )
            .await
            .unwrap(),
    );
    match opened {
        DbResponse::TxOpened { tx_handle, .. } => tx_handle,
        other => panic!("expected TxOpened, got {other:?}"),
    }
}

/// Run one batch inside the interactive transaction.
async fn tx_exec(
    handler: &ShamirDbHandler,
    session: &Session,
    db: &str,
    tx_handle: u64,
    batch: shamir_db::query::batch::BatchRequest,
) -> DbResponse {
    decode(
        &handler
            .handle(
                session,
                &encode(&DbRequest::TxExecute {
                    query_version: CURRENT_QUERY_LANG_VERSION,
                    db: db.into(),
                    tx_handle,
                    batch,
                }),
                &ConnectionServices::without_push(0),
            )
            .await
            .unwrap(),
    )
}

/// Assert the response is the staged-budget refusal.
fn assert_tx_too_large(res: &DbResponse) {
    match res {
        DbResponse::Error { fault } => {
            let (code, message) = shamir_server::db_handler::db_fault_parts(fault);
            assert_eq!(code, "tx_too_large", "expected tx_too_large, got {message}");
        }
        other => panic!("expected tx_too_large Error, got {other:?}"),
    }
}

/// The early budget refusal keeps the tx handle open: a follow-up COMMIT on
/// the same handle must NOT answer `tx_not_found` (that would mean the
/// end-of-batch abort path removed the handle instead).
async fn assert_handle_still_open(
    handler: &ShamirDbHandler,
    session: &Session,
    db: &str,
    tx_handle: u64,
) {
    let res = decode(
        &handler
            .handle(
                session,
                &encode(&DbRequest::TxCommit {
                    query_version: CURRENT_QUERY_LANG_VERSION,
                    visibility_wait: None,
                    db: db.into(),
                    tx_handle,
                }),
                &ConnectionServices::without_push(0),
            )
            .await
            .unwrap(),
    );
    if let DbResponse::Error { fault } = &res {
        let (code, message) = shamir_server::db_handler::db_fault_parts(fault);
        assert_ne!(code, "tx_not_found", "handle was removed; got {message}");
    }
}

/// A large UPDATE-by-condition inside an interactive transaction whose
/// staged rows exceed the interactive `max_tx_bytes` is refused.
///
/// Red-reason: before the interactive `max_tx_bytes` reached the conditional
/// write via `tx.set_staged_limit` (tx_handlers.rs:531 → engine
/// `RowBudget::of`/`charge`, row_budget.rs:17-27), a by-condition UPDATE
/// charged only the insert path: it collected and staged EVERY matched row
/// and any refusal could only come from the post-execution
/// `staged_bytes > max_tx_bytes` check (tx_handlers.rs:560) — i.e. at the
/// very end of the whole batch, after the full scan was staged, not from
/// the byte budget reaching the write path. The seeded population makes the
/// two refusals distinguishable: the collected OLD rows (~2280 B) blow the
/// 512-byte cap mid-scan, while what the tiny SET stages (~432 B) stays
/// under it, so the end-of-batch check can never be what fires and the
/// handle survives (assert_handle_still_open).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tx_large_update_by_condition_refused_over_interactive_byte_budget() {
    let shamir = make_db_with_table("prod", "main", "items").await;
    seed_padded_rows(&shamir, "prod", "main", "items", 12).await;
    let handler =
        ShamirDbHandler::new(shamir.clone()).with_tx_limits(TxLimitsCap { max_tx_bytes: 512 });
    let session = user_session();
    let tx_handle = tx_begin(&handler, &session, "prod").await;

    let (resolver, scope) = repo_scope(&shamir, "prod", "main", &["id", "data"]).await;
    let mut b = Batch::new();
    b.scopes([scope]);
    let filter = filter_lte(resolver.as_ref(), "id", 11i64).expect("filter lowers");
    b.try_update(
        "u",
        update("items")
            .where_(filter)
            .set(doc! { "data" => "u" })
            .scoped(resolver.clone()),
    )
    .expect("update registers");

    let res = tx_exec(&handler, &session, "prod", tx_handle, b.build()).await;
    assert_tx_too_large(&res);
    assert_handle_still_open(&handler, &session, "prod", tx_handle).await;
}

/// Same red-reason as the UPDATE case, for DELETE-by-condition: before the
/// staged limit reached the conditional path, the whole-table match was
/// staged first and only the end-of-batch `staged_bytes` check could refuse.
/// The DELETE stages only the 16-byte keys (12 × 16 = 192 B < 512), so on
/// the old code the batch is accepted, while the collected OLD records
/// (~2280 B) blow the cap on the new code; the handle survives the early
/// refusal (assert_handle_still_open).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tx_large_delete_by_condition_refused_over_interactive_byte_budget() {
    let shamir = make_db_with_table("prod", "main", "items").await;
    seed_padded_rows(&shamir, "prod", "main", "items", 12).await;
    let handler =
        ShamirDbHandler::new(shamir.clone()).with_tx_limits(TxLimitsCap { max_tx_bytes: 512 });
    let session = user_session();
    let tx_handle = tx_begin(&handler, &session, "prod").await;

    let (resolver, scope) = repo_scope(&shamir, "prod", "main", &["id", "data"]).await;
    let mut b = Batch::new();
    b.scopes([scope]);
    let filter = filter_lte(resolver.as_ref(), "id", 11i64).expect("filter lowers");
    b.try_delete("d", delete("items").where_(filter).scoped(resolver.clone()))
        .expect("delete registers");

    let res = tx_exec(&handler, &session, "prod", tx_handle, b.build()).await;
    assert_tx_too_large(&res);
    assert_handle_still_open(&handler, &session, "prod", tx_handle).await;
}

/// Named check that the interactive `max_tx_bytes` reaches the CONDITIONAL
/// write path: the SAME statement-by-condition over the SAME seeded
/// population is accepted under a generous cap (control) and refused with
/// `tx_too_large` under a 512-byte cap — a behaviour flip driven purely by
/// `set_staged_limit`, not by statement shape or wording.
///
/// Red-reason: on a build where the limit does not reach the conditional
/// write, BOTH legs are accepted — the UPDATE stages only the tiny NEW rows
/// (~12 × ~36 B < 512), so neither the budget nor the end-of-batch
/// staged-size check ever fires. The under/over flip exists ONLY when the
/// `RowBudget` charge of the collected OLD rows (~12 × ~190 B ≈ 2280 B)
/// reaches the by-condition write path.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tx_update_by_condition_accepted_under_budget_refused_over_it() {
    let shamir = make_db_with_table("prod", "main", "items").await;
    // 12 padded rows: collected old bytes ~2280 B ≫ 512; staged new bytes
    // ~432 B < 512 (see seed_padded_rows for the arithmetic).
    seed_padded_rows(&shamir, "prod", "main", "items", 12).await;
    let session = user_session();
    let (resolver, scope) = repo_scope(&shamir, "prod", "main", &["id", "data"]).await;

    let build = |max_tx_bytes: usize| {
        ShamirDbHandler::new(shamir.clone()).with_tx_limits(TxLimitsCap { max_tx_bytes })
    };
    let make_batch = || {
        let mut b = Batch::new();
        b.scopes([scope.clone()]);
        let filter = filter_lte(resolver.as_ref(), "id", 11i64).expect("filter lowers");
        b.try_update(
            "u",
            update("items")
                .where_(filter)
                .set(doc! { "data" => "u" })
                .scoped(resolver.clone()),
        )
        .expect("update registers");
        b.build()
    };

    // Control: a generous cap accepts the identical conditional UPDATE.
    let handler = build(64 * 1024 * 1024);
    let tx_handle = tx_begin(&handler, &session, "prod").await;
    let res = tx_exec(&handler, &session, "prod", tx_handle, make_batch()).await;
    assert!(
        matches!(res, DbResponse::TxBatch { .. }),
        "same statement must be accepted under a generous cap, got {res:?}"
    );

    // Small cap: the identical statement is refused.
    let handler = build(512);
    let tx_handle = tx_begin(&handler, &session, "prod").await;
    let res = tx_exec(&handler, &session, "prod", tx_handle, make_batch()).await;
    assert_tx_too_large(&res);
    assert_handle_still_open(&handler, &session, "prod", tx_handle).await;
}
