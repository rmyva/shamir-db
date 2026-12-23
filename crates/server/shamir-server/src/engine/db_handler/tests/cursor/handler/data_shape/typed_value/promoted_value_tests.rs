//! Typed-value fallback cursor tests, split by topic. Shared fixtures live
//! in `super::super::common`.

use std::sync::Arc;

use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;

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
use shamir_query_types::write::DVal;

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

/// Build `app.main.items` with a `score` (ORDER BY) column of type `Dec`
/// (`rust_decimal::Decimal`) via `Doc::set_dval` (the field-ID wire `DVal`
/// row model has no `Dec` variant, so the decimal is narrowed to `Float` --
/// the value's role here is only "a scalar with no comparable filter form").
/// `seq` is always present so drained rows can be identified uniquely.
async fn build_handler_with_dec_scores(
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

    let (resolver, scope) = repo_scope(&shamir, &["seq", "score"]).await;
    let mut b = Batch::new();
    b.scopes([scope]);
    for (i, score) in scores.iter().enumerate() {
        let row = doc! { "seq" => i as i64 }.set_dval(
            "score",
            DVal::Float(Decimal::from(*score).to_f64().expect("finite decimal")),
        );
        b.insert(
            format!("i{i}"),
            insert("items")
                .row(row)
                .build(resolver.as_ref())
                .expect("build insert"),
        );
    }
    let batch = b.build();
    shamir
        .execute_as(owner, "app", &batch)
        .await
        .expect("seed rows");

    ShamirDbHandler::new(Arc::new(shamir)).with_cursor_limits(cursor_limits)
}

/// Same as [`build_handler_with_dec_scores`] but for values above `i64::MAX`
/// (`DVal::Uint`, the field-ID wire's canonical unsigned form -- only values
/// greater than `i64::MAX` may use it). `seq` is always present so drained
/// rows can be identified uniquely.
async fn build_handler_with_big_scores(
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

    let (resolver, scope) = repo_scope(&shamir, &["seq", "score"]).await;
    let mut b = Batch::new();
    b.scopes([scope]);
    for (i, score) in scores.iter().enumerate() {
        let row = doc! { "seq" => i as i64 }
            .set_dval("score", DVal::Uint((i64::MAX as u64 + 1) + *score as u64));
        b.insert(
            format!("i{i}"),
            insert("items")
                .row(row)
                .build(resolver.as_ref())
                .expect("build insert"),
        );
    }
    let batch = b.build();
    shamir
        .execute_as(owner, "app", &batch)
        .await
        .expect("seed rows");

    ShamirDbHandler::new(Arc::new(shamir)).with_cursor_limits(cursor_limits)
}

/// Same as [`build_handler_with_dec_scores`] but for `Bin` (`Vec<u8>`) --
/// each row's `score` is a distinct single-byte binary value so an ASC keyset
/// scan (if it worked) would have a well-defined order.
///
/// F-1 (#792): binds a schema declaring `score: Bin, required` -- at the
/// time, `Bin` was (mistakenly) one of the accepted `TypeTag`s in the
/// schema-typed-scalar gate, so this kept the cursor eligible for `Keyset`
/// mode, exercising the W-2 per-value mechanism (`safe_seek_key` excluding
/// `Bin` unconditionally, since `compare_values` has no `(Bin, Bin)`
/// comparison arm) instead of being short-circuited to `Offset` before that
/// mechanism was ever reached.
///
/// F-18 (#811): `Bin` is now EXCLUDED from the gate's accepted `TypeTag` set
/// too -- `compare_values` never had a `(Bin, Bin)` arm, so a `Bin` column
/// could never actually benefit from Keyset mode; it only paid for the
/// null-probe read before degrading to the offset fallback on every call.
/// The schema binding is kept here (rather than dropped) so this test still
/// proves the exclusion holds even for a `keyset_safe: true`, schema-typed
/// `Bin` column -- not just a schemaless one.
async fn build_handler_with_bin_scores(
    scores: &[u8],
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
        shamir_db::engine::validator::schema::TypeTag::Bin,
    )
    .await;

    let (resolver, scope) = repo_scope(&shamir, &["seq", "score"]).await;
    let mut b = Batch::new();
    b.scopes([scope]);
    for (i, score) in scores.iter().enumerate() {
        let row = doc! { "seq" => i as i64 }.set_dval("score", DVal::Binary(vec![*score]));
        b.insert(
            format!("i{i}"),
            insert("items")
                .row(row)
                .build(resolver.as_ref())
                .expect("build insert"),
        );
    }
    let batch = b.build();
    shamir
        .execute_as(owner, "app", &batch)
        .await
        .expect("seed rows");

    ShamirDbHandler::new(Arc::new(shamir)).with_cursor_limits(cursor_limits)
}

/// W-3 regression, updated for F-1 (#792): a cursor over a `Dec` ORDER BY
/// column.
///
/// Pre-F-1 behavior (still exercised by the mechanism itself, just no
/// longer reachable from a schemaless setup): BEFORE W-3's fix,
/// `query_value_to_filter_value` returning `None` for `QueryValue::Dec` made
/// `boundary_filter` return `None` and `fetch_keyset_page` hard-error
/// ("cursor: keyset seek key has no comparable filter form") on the second
/// `FetchNext`. AFTER W-3's fix (unchanged by this task): `safe_seek_key`
/// would detect the unconvertible `Dec` value and degrade `seek_key` to
/// `None`, riding the offset-bookmark safety net while `state.mode` stayed
/// `Keyset` (pinned from shape).
///
/// F-1 (#792) changes what actually gates this: `Dec` has no accepted
/// `TypeTag` in the schema-typed-scalar gate (only `Int`/`Bool`/`String`
/// qualify -- `Bin` also qualified at F-1 time, but was excluded too by
/// F-18 (#811)), so a `Dec` ORDER BY column can never reach `Keyset` mode
/// at all anymore, schema-bound or not -- the gate now short-circuits the
/// whole keyset attempt BEFORE `safe_seek_key`'s per-value mechanism would
/// ever run. This test now pins `PaginationMode::Offset` from creation
/// (rather than the old "Keyset shape, but `seek_key` empties per-call"
/// story) -- the end-to-end no-loss, no-hard-error guarantee is unchanged.
#[tokio::test]
async fn dec_order_by_value_now_forces_offset_mode_no_hard_error() {
    let scores = [5, 3, 1, 4, 2];
    let handler = build_handler_with_dec_scores(&scores, CursorLimitsCap::UNLIMITED).await;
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
        "F-1 (#792): Dec has no accepted TypeTag in the schema-typed-scalar gate, so this \
         schemaless Dec column must fall back to PaginationMode::Offset from creation -- \
         W-3's per-value safe_seek_key fallback is no longer reachable here at all"
    );

    // Draining must NOT hard-error -- before W-3's fix, this loop's second
    // `FetchNext` would have returned `DbResponse::Error` instead of a
    // `CursorPage`. That guarantee still holds under Offset mode.
    drain_seqs(&handler, &session, cursor_id, 2, &mut seqs).await;

    seqs.sort_unstable();
    assert_eq!(
        seqs,
        vec![0, 1, 2, 3, 4],
        "every row must appear exactly once via offset-mode pagination -- no hard error, no loss"
    );
}

/// W-3 regression, updated for F-1 (#792): same as the `Dec` test above, but
/// for `Big` (`num_bigint::BigInt`) -- `Big` has no `TypeTag` variant at all
/// (checked `type_tag.rs`), so it can never pass the schema-typed-scalar
/// gate under ANY schema, exactly like `Dec`.
#[tokio::test]
async fn big_order_by_value_now_forces_offset_mode_no_hard_error() {
    let scores = [5, 3, 1, 4, 2];
    let handler = build_handler_with_big_scores(&scores, CursorLimitsCap::UNLIMITED).await;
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
        "F-1 (#792): Big has no TypeTag at all, so this schemaless Big column must fall \
         back to PaginationMode::Offset from creation"
    );

    drain_seqs(&handler, &session, cursor_id, 2, &mut seqs).await;

    seqs.sort_unstable();
    assert_eq!(
        seqs,
        vec![0, 1, 2, 3, 4],
        "every row must appear exactly once via offset-mode pagination -- no hard error, no loss"
    );
}

/// W-2 regression, updated for F-18 (#811): a keyset-requesting cursor over
/// a `Bin` ORDER BY column must ride the offset-mode bookmark (every row
/// exactly once), not the OLD silent drop.
///
/// BEFORE W-2's fix: `Bin` converts fine to `FilterValue::Binary`, so
/// `boundary_filter` built a filter that LOOKED valid, but `compare_values`
/// has no `(Bin, Bin)` arm -- the filter matched nothing past page 1, and the
/// cursor reported a clean `has_more: false` having silently dropped every
/// remaining row. AFTER W-2's fix (still true, but no longer reachable from
/// here): `safe_seek_key` would explicitly exclude `Bin`, so `seek_key` was
/// `None` from the first page onward while `state.mode` stayed `Keyset`
/// (pinned from shape) -- a per-CALL fallback.
///
/// AFTER F-18 (#811, this task): `Bin` is excluded from the schema-typed-
/// scalar GATE itself (`order_by_column_is_schema_typed_scalar`'s accepted
/// set narrowed to `Int | Bool | String`), since `compare_values` never had
/// a `(Bin, Bin)` arm and a `Bin` column could therefore never actually
/// benefit from Keyset mode -- it only paid for the null-probe read before
/// degrading anyway. So this schema-typed `Bin` column now pins
/// `PaginationMode::Offset` from `create_cursor` time, same as `Dec`/`Big`/
/// `List` above -- W-2's per-call `safe_seek_key` mechanism is no longer
/// reached at all for `Bin`, made moot by the gate-level exclusion. The
/// end-to-end no-loss guarantee (every row exactly once, no silent drop) is
/// unchanged.
#[tokio::test]
async fn bin_order_by_value_now_forces_offset_mode_no_silent_drop() {
    let scores: [u8; 5] = [50, 30, 10, 40, 20];
    let handler = build_handler_with_bin_scores(&scores, CursorLimitsCap::UNLIMITED).await;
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
        "F-18 (#811): Bin is now excluded from the schema-typed-scalar gate's accepted \
         TypeTag set (compare_values never had a (Bin, Bin) arm, so Keyset mode could never \
         actually benefit this column) -- this schema-typed Bin column must fall back to \
         PaginationMode::Offset from creation, same as Dec/Big/List, not ride a per-call \
         seek_key fallback under a Keyset-pinned mode"
    );

    drain_seqs(&handler, &session, cursor_id, 2, &mut seqs).await;

    seqs.sort_unstable();
    assert_eq!(
        seqs,
        vec![0, 1, 2, 3, 4],
        "every row must appear exactly once via offset-mode pagination -- before W-2's fix \
         every row past page 1 was silently dropped with a clean has_more: false, the exact \
         CR-D2 failure shape; the gate-level exclusion (F-18) preserves that no-loss guarantee \
         by a different mechanism"
    );
}

/// W-2 regression, `List` variant, updated for F-1 (#792): same scenario as
/// `Bin` above, but for `QueryValue::List` (converts to `FilterValue::Array`
/// fine, but `compare_values` has no `(List, List)` arm either). `List` is a
/// CONTAINER type -- `TypeTag::List` is excluded from the schema-typed-scalar
/// gate's accepted set regardless of schema (containers can hold
/// heterogeneous/nested values, so schema enforcement of the outer type
/// alone doesn't prove the boundary-filter comparison is safe) -- so this
/// column can never reach `Keyset` mode at all, schema-bound or not, same as
/// the `Dec`/`Big` tests above (and, since F-18 (#811), the `Bin` test above
/// too -- though `Bin` is excluded for a different reason: a missing
/// `compare_values` arm on an otherwise fixed, non-container scalar, not
/// because it's a container).
#[tokio::test]
async fn list_order_by_value_now_forces_offset_mode_no_silent_drop() {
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
    for i in 0..5i64 {
        let row =
            doc! { "seq" => i }.set_dval("score", DVal::Array(vec![DVal::Int(i), DVal::Int(i)]));
        b.insert(
            format!("i{i}"),
            insert("items")
                .row(row)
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
        "F-1 (#792): List is a container TypeTag, excluded from the schema-typed-scalar gate \
         regardless of schema -- this column must fall back to PaginationMode::Offset from \
         creation"
    );

    drain_seqs(&handler, &session, cursor_id, 2, &mut seqs).await;

    seqs.sort_unstable();
    assert_eq!(
        seqs,
        vec![0, 1, 2, 3, 4],
        "every row must appear exactly once via offset-mode pagination -- no silent drop"
    );
}
