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

// ---------------------------------------------------------------------------
// F-1 (#792, release blocker) — keyset cursor: gate on schema-typed
// homogeneous scalar.
//
// Two residual gaps left open by CR-D2/W-2/W-3 (mixed `QueryValue` type in
// one ORDER BY column; `NaN` in an `F64` column) have no cheap runtime probe
// the way `Null` has `Filter::IsNull`. Instead of a probe, `create_cursor`
// now gates keyset eligibility on the table's bound SCHEMA (if any): a
// schema-enforced, fixed, non-container scalar `TypeTag` (`Int`/`Bool`/
// `String`) on the ORDER BY column proves every row satisfying that
// schema is provably homogeneous by construction (mixed-type is
// impossible). `F64`/`Dec`/`Big`/containers/`Any` stay excluded even under
// schema (schema enforcement does not reject `NaN` on `F64`, and containers
// can hold heterogeneous nested values). `Bin` was originally accepted here
// too but was excluded by F-18 (#811): `compare_values` never had a
// `(Bin, Bin)` arm, so a `Bin` column could never actually benefit from
// Keyset mode. A column with NO bound schema at all (the common
// schemaless-document case) keeps using `PaginationMode::Offset`
// unconditionally, conservative by default.
// ---------------------------------------------------------------------------

/// A table with a schema declaring the ORDER BY field as `Int` and
/// `required: true` -> cursor uses `PaginationMode::Keyset`. This is the
/// core positive case the schema gate exists to enable.
#[tokio::test]
async fn schema_typed_int_required_order_by_uses_keyset_mode() {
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

    let (resolver, scope) = repo_scope(&shamir, &["seq", "score"]).await;
    let mut b = Batch::new();
    b.scopes([scope]);
    for i in 0..5i64 {
        b.insert(
            format!("i{i}"),
            insert("items")
                .row(doc! { "seq" => i, "score" => 4 - i })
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
        "a schema-typed Int (required) ORDER BY column passes the schema gate and reaches Keyset \
         mode -- bind_schema sets keyset_safe: true (table was empty at bind time)"
    );

    drain_seqs(&handler, &session, cursor_id, 2, &mut seqs).await;

    seqs.sort_unstable();
    assert_eq!(
        seqs,
        vec![0, 1, 2, 3, 4],
        "every row must appear exactly once"
    );
}

/// A table with a schema declaring the ORDER BY field as `F64` -> cursor
/// falls back to `Offset` even though the shape check alone would have
/// picked `Keyset` -- regression test proving the `F64` exclusion holds even
/// when a schema IS bound (schema enforcement cannot rule out `NaN` on an
/// `F64` field, per `FieldRule::check_f64`, so `F64` is excluded
/// unconditionally, not just for schemaless columns).
#[tokio::test]
async fn schema_typed_f64_order_by_still_forces_offset_mode() {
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
        shamir_db::engine::validator::schema::TypeTag::F64,
    )
    .await;

    let (resolver, scope) = repo_scope(&shamir, &["seq", "score"]).await;
    let mut b = Batch::new();
    b.scopes([scope]);
    for i in 0..5i64 {
        b.insert(
            format!("i{i}"),
            insert("items")
                .row(doc! { "seq" => i, "score" => (4 - i) as f64 })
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
        "F64 must be excluded from the schema-typed-scalar gate even when a schema IS \
         bound -- schema enforcement cannot rule out NaN on an F64 field"
    );

    drain_seqs(&handler, &session, cursor_id, 2, &mut seqs).await;

    seqs.sort_unstable();
    assert_eq!(
        seqs,
        vec![0, 1, 2, 3, 4],
        "every row must appear exactly once"
    );
}

/// A table with NO schema bound at all (schemaless) -> cursor falls back to
/// `Offset` -- regression test for the conservative default, using a plain
/// `Int` ORDER BY column that WOULD have been keyset-eligible under the OLD
/// shape-only gate.
#[tokio::test]
async fn schemaless_table_order_by_forces_offset_mode() {
    // build_handler_with_rows seeds a schemaless `app.main.items` table with
    // no validator bound at all.
    let handler = build_handler_with_rows(5, CursorLimitsCap::UNLIMITED).await;
    let v = field_ids(&handler, &["v"]).await.remove(0);
    let session = alice_session();

    let query = ordered_query(&handler, "v").await;
    let resp = send(
        &handler,
        &session,
        create_cursor_req(&handler, query, 2).await,
    )
    .await;
    let (cursor_id, mut seen_vs) = match resp {
        DbResponse::CursorPage {
            cursor_id,
            page,
            has_more,
        } => {
            assert!(has_more, "5 rows / page_size 2 -> more pages remain");
            let vs: Vec<i64> = page
                .records
                .iter()
                .map(|r| record_i64(r, v).expect("v present"))
                .collect();
            (cursor_id, vs)
        }
        other => panic!("expected CursorPage, got {other:?}"),
    };

    assert_eq!(
        pinned_mode(&handler, cursor_id, &ALICE_SID),
        PaginationMode::Offset,
        "F-1 (#792): a table with NO schema validator bound at all must fall back to \
         PaginationMode::Offset unconditionally, even for an otherwise keyset-shape-eligible \
         Int ORDER BY column -- the conservative default for the common schemaless-document \
         case"
    );

    loop {
        let resp = send(&handler, &session, fetch_next_req(cursor_id, 2)).await;
        match resp {
            DbResponse::CursorPage { page, has_more, .. } => {
                for r in &page.records {
                    seen_vs.push(record_i64(r, v).expect("v present"));
                }
                if !has_more {
                    break;
                }
            }
            other => panic!("expected CursorPage, got {other:?}"),
        }
    }

    seen_vs.sort_unstable();
    assert_eq!(
        seen_vs,
        (0..5).collect::<Vec<i64>>(),
        "every row must appear exactly once under offset-mode pagination"
    );
}
