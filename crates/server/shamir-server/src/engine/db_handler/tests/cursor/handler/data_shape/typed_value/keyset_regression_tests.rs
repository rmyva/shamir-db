//! Typed-value fallback cursor tests, split by topic. Shared fixtures live
//! in `super::super::common`.

use std::sync::Arc;

use shamir_db::access::{principal64, Actor};
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::ShamirDb;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::doc;
use shamir_query_builder::write::insert;
use shamir_query_builder::Query;
use shamir_query_types::read::ReadQuery;
use shamir_query_types::wire::DbResponse;

use crate::cursor_registry::PaginationMode;
use crate::db_handler::config::CursorLimitsCap;
use crate::db_handler::handler::ShamirDbHandler;

use super::super::super::common::*;

/// Build a ReadQuery over `app.main.items` ordered by `field`, with the
/// textual field lowered through the repo's live dictionary (field-ID wire).
async fn ordered_query(handler: &ShamirDbHandler, field: &str) -> ReadQuery {
    let (resolver, _scope) = repo_scope(handler.db(), &["seq", "score", "v"]).await;
    Query::with_repo("main", "items")
        .with_scope(resolver)
        .order_by_asc(field)
        .build()
        .expect("build query")
}

/// Regression guard: a `Str` ORDER BY column (one of the types that was
/// ALREADY safe, per CR-D2's own regression-test convention) must stay green
/// AND must still actually exercise the real Keyset code path -- this fix
/// must not accidentally start routing safe types through the new fallback
/// check.
///
/// F-1 (#792): `String` is one of the accepted `TypeTag`s in the
/// schema-typed-scalar gate, so this test binds a schema declaring
/// `score: String, required` -- without it, this schemaless column would now
/// (correctly) fall back to `PaginationMode::Offset` from creation, same as
/// every other schemaless column, and this test would no longer exercise
/// genuine Keyset-mode seeking at all.
#[tokio::test]
async fn str_order_by_regression_still_uses_real_keyset_seek() {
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
        shamir_db::engine::validator::schema::TypeTag::String,
    )
    .await;

    let (resolver, scope) = repo_scope(&shamir, &["seq", "score"]).await;
    let mut b = Batch::new();
    b.scopes([scope]);
    let labels = ["ee", "cc", "aa", "dd", "bb"];
    for (i, label) in labels.iter().enumerate() {
        b.insert(
            format!("i{i}"),
            insert("items")
                .row(doc! { "seq" => i as i64, "score" => label.to_string() })
                .build(resolver.as_ref())
                .expect("build insert"),
        );
    }
    let batch = b.build();
    shamir
        .execute_as(owner, "app", &batch)
        .await
        .expect("seed rows");

    let handler =
        ShamirDbHandler::new(Arc::new(shamir)).with_cursor_limits(CursorLimitsCap::UNLIMITED);
    let seq = field_ids(&handler, &["seq"]).await.remove(0);
    let session = alice_session();

    let query = ordered_query(&handler, "score").await;
    let resp = send(
        &handler,
        &session,
        create_cursor_req(&handler, query, 2).await,
    )
    .await;
    let (cursor_id, mut seqs) = match resp {
        DbResponse::CursorPage {
            cursor_id,
            page,
            has_more,
        } => {
            assert!(has_more, "5 rows / page_size 2 -> more pages remain");
            let seqs: Vec<i64> = page
                .records
                .iter()
                .map(|r| record_i64(r, seq).expect("seq present"))
                .collect();
            (cursor_id, seqs)
        }
        other => panic!("expected CursorPage, got {other:?}"),
    };

    assert_eq!(
        pinned_mode(&handler, cursor_id, &ALICE_SID),
        PaginationMode::Keyset,
        "a Str ORDER BY column was already safe pre-this-task -- must stay Keyset mode, not \
         get accidentally routed through the new Bin/List/Dec/Big fallback check"
    );

    drain_seqs(&handler, &session, cursor_id, 2, &mut seqs).await;

    seqs.sort_unstable();
    assert_eq!(
        seqs,
        vec![0, 1, 2, 3, 4],
        "regression: a Str ORDER BY column must still page correctly via genuine keyset \
         seeking (labels sort aa < bb < cc < dd < ee)"
    );
}

/// Positive keyset test for `Bool` (F-18, #811): both the `/crush` post-wave
/// review and the deeper static-audit review flagged that `Bool` is one of
/// the accepted `TypeTag`s in the schema-typed-scalar gate and is genuinely
/// comparable via `compare_values` (`resolve.rs`'s `(Value::Bool(a),
/// Value::Bool(b)) => Some(a.cmp(b))` arm, `false < true`) -- yet, unlike
/// `Int`/`Str`, there was no POSITIVE test proving a schema-typed `Bool`
/// ORDER BY column actually reaches `PaginationMode::Keyset` and pages
/// correctly through genuine keyset seeking, not just the offset fallback.
#[tokio::test]
async fn bool_order_by_regression_uses_real_keyset_seek() {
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
        shamir_db::engine::validator::schema::TypeTag::Bool,
    )
    .await;

    let (resolver, scope) = repo_scope(&shamir, &["seq", "score"]).await;
    let mut b = Batch::new();
    b.scopes([scope]);
    let flags = [true, false, true, false, true];
    for (i, flag) in flags.iter().enumerate() {
        b.insert(
            format!("i{i}"),
            insert("items")
                .row(doc! { "seq" => i as i64, "score" => *flag })
                .build(resolver.as_ref())
                .expect("build insert"),
        );
    }
    let batch = b.build();
    shamir
        .execute_as(owner, "app", &batch)
        .await
        .expect("seed rows");

    let handler =
        ShamirDbHandler::new(Arc::new(shamir)).with_cursor_limits(CursorLimitsCap::UNLIMITED);
    let seq = field_ids(&handler, &["seq"]).await.remove(0);
    let session = alice_session();

    let query = ordered_query(&handler, "score").await;
    let resp = send(
        &handler,
        &session,
        create_cursor_req(&handler, query, 2).await,
    )
    .await;
    let (cursor_id, mut seqs) = match resp {
        DbResponse::CursorPage {
            cursor_id,
            page,
            has_more,
        } => {
            assert!(has_more, "5 rows / page_size 2 -> more pages remain");
            let seqs: Vec<i64> = page
                .records
                .iter()
                .map(|r| record_i64(r, seq).expect("seq present"))
                .collect();
            (cursor_id, seqs)
        }
        other => panic!("expected CursorPage, got {other:?}"),
    };

    assert_eq!(
        pinned_mode(&handler, cursor_id, &ALICE_SID),
        PaginationMode::Keyset,
        "a schema-typed Bool ORDER BY column is one of the accepted TypeTags in the \
         schema-typed-scalar gate, and compare_values has a working (Bool, Bool) arm -- this \
         must reach genuine PaginationMode::Keyset, not fall back to Offset"
    );

    drain_seqs(&handler, &session, cursor_id, 2, &mut seqs).await;

    seqs.sort_unstable();
    assert_eq!(
        seqs,
        vec![0, 1, 2, 3, 4],
        "every row must appear exactly once via genuine keyset seeking over a Bool ORDER BY \
         column (false < true, with tie runs on each side)"
    );
}

/// Regression guard: an `Int` ORDER BY column with duplicate-value tie runs
/// (the review's own CR-A4 scenario) must remain unaffected by this task's
/// new per-value safety check -- `Int` is trivially convertible AND
/// comparable, so `safe_seek_key` must be a no-op for it.
#[tokio::test]
async fn int_order_by_regression_still_uses_real_keyset_seek() {
    let handler = build_handler_with_scores(&[10, 10, 10, 10], CursorLimitsCap::UNLIMITED).await;
    let seq = field_ids(&handler, &["seq"]).await.remove(0);
    let session = alice_session();

    let query = ordered_query(&handler, "score").await;
    let resp = send(
        &handler,
        &session,
        create_cursor_req(&handler, query, 2).await,
    )
    .await;
    let (cursor_id, mut seqs) = match resp {
        DbResponse::CursorPage {
            cursor_id,
            page,
            has_more,
        } => {
            assert!(has_more, "4 rows / page_size 2 -> more pages remain");
            let seqs: Vec<i64> = page
                .records
                .iter()
                .map(|r| record_i64(r, seq).expect("seq present"))
                .collect();
            (cursor_id, seqs)
        }
        other => panic!("expected CursorPage, got {other:?}"),
    };

    assert_eq!(
        pinned_mode(&handler, cursor_id, &ALICE_SID),
        PaginationMode::Keyset,
        "Int must stay Keyset mode -- unaffected by the new Bin/List/Dec/Big safety check"
    );

    drain_seqs(&handler, &session, cursor_id, 2, &mut seqs).await;

    seqs.sort_unstable();
    assert_eq!(
        seqs,
        vec![0, 1, 2, 3],
        "regression: Int tie-run handling (CR-A4) must remain intact"
    );
}

/// Regression guard: an `F64` ORDER BY column (no NaN, no ties) must still
/// paginate correctly -- but, since F-1 (#792), via `PaginationMode::Offset`,
/// not genuine keyset seeking. `F64` is UNCONDITIONALLY excluded from the
/// schema-typed-scalar gate's accepted `TypeTag` set (schema enforcement
/// cannot rule out `NaN` on an `F64` field, per `FieldRule::check_f64`), so
/// this column can never reach Keyset mode regardless of whether a schema is
/// bound -- distinct from the `int_order_by_regression` test, which DOES
/// stay Keyset for the OTHER previously-safe numeric scalar type once a
/// schema is bound.
#[tokio::test]
async fn f64_order_by_regression_paginates_correctly_via_offset() {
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

    let (resolver, scope) = repo_scope(&shamir, &["seq", "score"]).await;
    let mut b = Batch::new();
    b.scopes([scope]);
    let values = [5.5f64, 3.3, 1.1, 4.4, 2.2];
    for (i, v) in values.iter().enumerate() {
        b.insert(
            format!("i{i}"),
            insert("items")
                .row(doc! { "seq" => i as i64, "score" => *v })
                .build(resolver.as_ref())
                .expect("build insert"),
        );
    }
    let batch = b.build();
    shamir
        .execute_as(owner, "app", &batch)
        .await
        .expect("seed rows");

    let handler =
        ShamirDbHandler::new(Arc::new(shamir)).with_cursor_limits(CursorLimitsCap::UNLIMITED);
    let seq = field_ids(&handler, &["seq"]).await.remove(0);
    let session = alice_session();

    let query = ordered_query(&handler, "score").await;
    let resp = send(
        &handler,
        &session,
        create_cursor_req(&handler, query, 2).await,
    )
    .await;
    let (cursor_id, mut seqs) = match resp {
        DbResponse::CursorPage {
            cursor_id,
            page,
            has_more,
        } => {
            assert!(has_more, "5 rows / page_size 2 -> more pages remain");
            let seqs: Vec<i64> = page
                .records
                .iter()
                .map(|r| record_i64(r, seq).expect("seq present"))
                .collect();
            (cursor_id, seqs)
        }
        other => panic!("expected CursorPage, got {other:?}"),
    };

    assert_eq!(
        pinned_mode(&handler, cursor_id, &ALICE_SID),
        PaginationMode::Offset,
        "F-1 (#792): F64 must NEVER reach Keyset mode -- the schema-typed-scalar gate \
         unconditionally excludes F64 (NaN cannot be ruled out even under a schema)"
    );

    drain_seqs(&handler, &session, cursor_id, 2, &mut seqs).await;

    seqs.sort_unstable();
    assert_eq!(
        seqs,
        vec![0, 1, 2, 3, 4],
        "regression: a non-NaN F64 ORDER BY column must still page correctly, now via \
         offset-mode pagination"
    );
}
