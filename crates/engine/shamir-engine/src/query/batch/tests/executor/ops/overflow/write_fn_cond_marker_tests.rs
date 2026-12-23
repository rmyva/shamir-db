//! Extracted from `write_value_resolution_tests.rs`: `$fn` marker
//! resolution (plus the fail-closed refusal of a same-row `$ref` inside an
//! INSERT template) and `$cond` branch resolution inside write values.
//! Imports and shared helpers (`table_scope`) come from the parent module
//! via `use super::*;`.
//!
//! FK1 typing: `resolve_write_value` takes TYPED `DVal` operands
//! (`DVal::Map` keyed by `FieldId`, `DVal::Executable(FilterValue)`), so the
//! direct resolver unit tests below build `DVal` operands directly — they
//! never construct name-keyed `QueryValue` marker maps. The refusal of a
//! name-keyed `$ref` marker is a codec-boundary contract of
//! `shamir-query-types` (the numeric-only FilterValue decoder refuses it
//! with `EXTERNAL_ENUM_INVALID_IDENTIFIER`) and is asserted there
//! (`named_decode_refuses_*` test), not against the resolver.

use super::*;

use crate::query::batch::tests::executor::common::default_repo_scope;
use crate::query::batch::BatchError;
use shamir_query_types::filter::Filter;
use shamir_query_types::filter::{FilterExpr, FilterExprOp};
use shamir_query_types::read::OutputSlot;
use shamir_query_types::read::{FieldTarget, IdPath};
use shamir_query_types::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER;

/// A single-segment `$ref` operand pointing at the field with numeric `id`
/// (typed: no named decode involved).
fn field_ref(id: u64) -> FilterValue {
    FilterValue::FieldRef {
        path: FieldTarget::Source(
            IdPath::new(vec![FieldId::new(id).expect("nonzero field id")])
                .expect("non-empty id path"),
        ),
    }
}

/// Unit-level (typed operand): a `$fn`+$ref marker carried as
/// `DVal::Executable` PASSES THROUGH `resolve_write_value` unchanged — the
/// resolver deliberately leaves `$fn` calls whose args contain `$ref` for
/// the table layer's `resolve_computed_record` (see param_subst.rs's
/// "$ref is out of scope" doc), so the pass-through the function name pins
/// is the real contract.
#[test]
fn resolve_write_value_passes_through_fn_call_with_field_ref_unchanged() {
    let interner = Interner::new();
    let resolved_refs = new_map();
    let ctx = FilterContext::new(&interner, &resolved_refs);

    // $fn(strings/lower($ref(email))) as a typed executable operand.
    let value = DVal::Executable(func("strings/lower", [field_ref(1)]));
    let resolved = resolve_write_value(&value, &ctx).unwrap();
    assert_eq!(
        resolved, value,
        "a $fn+$ref executable operand must pass through unchanged — \
         resolving $ref is the table layer's job, not this resolver's"
    );
}

/// CODEC BOUNDARY: a name-keyed `{"$ref": [...]}` map can never become a
/// `FilterValue`/`DVal::Executable` operand in the first place — the decoder
/// in `read/filter_value_decoder.rs` is numeric-only and refuses the string
/// key with `EXTERNAL_ENUM_INVALID_IDENTIFIER`. This refusal lives in the
/// codec, not in the `DVal` resolver.
#[test]
fn named_decode_refuses_field_ref_marker_at_codec_boundary() {
    let bytes = rmp_serde::to_vec_named(&mpack!({"$ref": ["email"]}))
        .expect("QueryValue named serialization is infallible");
    let err = rmp_serde::from_slice::<FilterValue>(&bytes)
        .expect_err("name-keyed $ref markers must be a decode refusal");
    let msg = err.to_string();
    assert!(
        msg.contains(EXTERNAL_ENUM_INVALID_IDENTIFIER),
        "expected the numeric-only decoder's identifier refusal, got: {msg}"
    );
}

/// Unit-level (typed operand): a `$fn` call with a `$ref` nested two levels
/// down (inside an `$expr` that is itself an argument of the `$fn`) is also
/// detected and passed through unchanged — the "anywhere, recursively"
/// requirement, pinned as the pass-through contract it actually is.
#[test]
fn resolve_write_value_passes_through_fn_call_with_nested_field_ref_unchanged() {
    let interner = Interner::new();
    let resolved_refs = new_map();
    let ctx = FilterContext::new(&interner, &resolved_refs);

    // $fn(math/abs($expr(op=add, args=[$ref(a), 1]))) as a typed operand.
    let nested = FilterValue::Expr {
        expr: FilterExpr {
            op: FilterExprOp::Add,
            args: vec![field_ref(1), FilterValue::Int(1)],
        },
    };
    let value = DVal::Executable(func("math/abs", [nested]));
    let resolved = resolve_write_value(&value, &ctx).unwrap();
    assert_eq!(
        resolved, value,
        "a $fn call with a $ref nested inside an $expr argument must still \
         pass through unchanged (the nested $ref is detected by the \
         resolver's recursive scan and left for the table layer)"
    );
}

/// Non-regression (typed operand): a `$fn` call with NO `$ref` anywhere in
/// its args (the #641 case this resolver already supports) still resolves
/// fully, exactly as before this fix — to a `DVal` scalar.
#[test]
fn resolve_write_value_still_resolves_fn_call_without_field_ref() {
    let interner = Interner::new();
    let resolved_refs = new_map();
    let ctx = FilterContext::new(&interner, &resolved_refs);

    let value = DVal::Executable(func("strings/lower", [FilterValue::from("EVE")]));
    let resolved = resolve_write_value(&value, &ctx).unwrap();
    assert_eq!(
        resolved,
        DVal::String("eve".to_string()),
        "a $fn call with no $ref in its args must still resolve to its real \
         computed value (unaffected by the $ref pass-through fix)"
    );
}

/// Integration/end-to-end: a single INSERT row carries BOTH a `$fn`+`$ref`
/// field (passed through the batch layer and resolved by the table layer
/// against the row's own literal sibling fields, `resolve_computed_dval` in
/// write_helpers.rs) AND a genuine `$query` field (resolved at the batch
/// level by `resolve_insert_dval`). Both must end up correct after the full
/// insert pipeline: the two resolution paths coexist in the same row.
#[tokio::test]
async fn insert_row_with_fn_ref_and_query_ref_siblings_both_resolve_correctly() {
    let resolver = setup_resolver().await;
    let wire_scope = default_repo_scope(&resolver.db).await;
    let users_scope = table_scope(&resolver, "users", &["name"]).await;
    let orders_scope = table_scope(&resolver, "orders", &["email", "email_norm", "owner"]).await;

    let mut seed = Batch::new();
    seed.id(1);
    seed.try_insert(
        "seed_users",
        write::insert("users").row(doc().set("name", "Judy").unwrap()),
        &users_scope,
    )
    .unwrap();
    let seed_req = {
        seed.scopes([wire_scope.clone()]);
        seed.build()
    };
    execute_batch(&seed_req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let mut b = Batch::new();
    b.id(2);
    let users = b
        .try_query(
            "users",
            Query::from("users").with_scope(Rc::clone(&users_scope)),
        )
        .unwrap();
    b.try_insert(
        "make_row",
        write::insert("orders").row(
            doc()
                .set("email", "J@X.COM")
                .unwrap()
                // Table-layer computed value: `$fn`+`$ref` against the SAME
                // row's sibling `email` field; left untouched by the batch
                // layer and resolved by the table layer.
                .set(
                    "email_norm",
                    func(
                        "strings/lower",
                        [col(&orders_scope, "email").expect("field must resolve")],
                    ),
                )
                .unwrap()
                // Batch-level resolution: a genuine `$query` reference to
                // another query's result in this same batch.
                .set(
                    "owner",
                    users
                        .first()
                        .field(&users_scope, [NavStepInput::Key("name".to_string())])
                        .unwrap(),
                )
                .unwrap(),
        ),
        &orders_scope,
    )
    .unwrap();
    let req = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };

    execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .expect("a same-row $fn($ref) insert template resolves at the table layer");

    let mut verify = Batch::new();
    verify.id(3);
    let verify_check = verify
        .try_query(
            "check",
            Query::from("orders").with_scope(Rc::clone(&orders_scope)),
        )
        .unwrap();
    let verify_req = {
        verify.scopes([wire_scope.clone()]);
        verify.build()
    };
    let verify_resp = execute_batch(&verify_req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
    let rows = &verify_resp.results[&OpSlot(verify_check.slot())].records;
    assert_eq!(rows.len(), 1);
    assert_eq!(
        direct_row_str(&rows[0], &resolver, "orders", "email_norm").await,
        Some("j@x.com".to_owned()),
        "the $fn+$ref field must be resolved by the table layer against the \n         row's own literal 'email' field"
    );
    assert_eq!(
        direct_row_str(&rows[0], &resolver, "orders", "owner").await,
        Some("Judy".to_owned()),
        "the sibling $query field must still resolve at the batch level"
    );
}

// ============================================================================
// $cond inside a write value resolves at execution time
// ============================================================================

#[tokio::test]
async fn insert_value_with_cond_resolves_true_branch() {
    let resolver = setup_resolver().await;
    let wire_scope = default_repo_scope(&resolver.db).await;
    let orders_scope = table_scope(&resolver, "orders", &["total", "band"]).await;

    let mut b = Batch::new();
    b.id(1);
    // `$cond`'s `if` uses `Filter::ValueCompare` (value-vs-value, no record
    // needed) — the same "no per-row record" constraint write-value
    // resolution has (mirrors `when`'s documented exclusion).
    let band = cond(filter::value_gte(100_i64, 50_i64), "high", "low");
    b.try_insert(
        "make_row",
        write::insert("orders").row(doc().set("total", 100).unwrap().set("band", band).unwrap()),
        &orders_scope,
    )
    .unwrap();
    let check = b
        .try_query(
            "check",
            Query::from("orders").with_scope(Rc::clone(&orders_scope)),
        )
        .unwrap();
    let req = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };

    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let rows = &resp.results[&OpSlot(check.slot())].records;
    assert_eq!(rows.len(), 1);
    assert_eq!(
        direct_row_str(&rows[0], &resolver, "orders", "band").await,
        Some("high".to_owned()),
        "the $cond marker inside the INSERT value must resolve its TRUE \
         branch to the real value, not be stored as the literal marker map"
    );
}

#[tokio::test]
async fn insert_value_with_cond_resolves_false_branch() {
    let resolver = setup_resolver().await;
    let wire_scope = default_repo_scope(&resolver.db).await;
    let orders_scope = table_scope(&resolver, "orders", &["total", "band"]).await;

    let mut b = Batch::new();
    b.id(1);
    let band = cond(filter::value_gte(10_i64, 50_i64), "high", "low");
    b.try_insert(
        "make_row",
        write::insert("orders").row(doc().set("total", 10).unwrap().set("band", band).unwrap()),
        &orders_scope,
    )
    .unwrap();
    let check = b
        .try_query(
            "check",
            Query::from("orders").with_scope(Rc::clone(&orders_scope)),
        )
        .unwrap();
    let req = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };

    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let rows = &resp.results[&OpSlot(check.slot())].records;
    assert_eq!(rows.len(), 1);
    assert_eq!(
        direct_row_str(&rows[0], &resolver, "orders", "band").await,
        Some("low".to_owned())
    );
}

/// A condition on a selected output has nothing to read in a write: it was
/// false for every row, and the `else` branch was stored.
#[tokio::test]
async fn write_value_with_an_unanswerable_cond_is_refused_at_batch_entry() {
    let resolver = setup_resolver().await;
    let wire_scope = default_repo_scope(&resolver.db).await;
    let orders_scope = table_scope(&resolver, "orders", &["total", "band"]).await;
    let band = cond(
        Filter::Eq {
            field: FieldTarget::Output(OutputSlot(0)),
            value: FilterValue::Int(1),
        },
        "high",
        "low",
    );

    let mut b = Batch::new();
    b.id(1);
    // An earlier write of the same batch must not run either.
    b.try_insert(
        "before",
        write::insert("orders").row(doc().set("total", 1).unwrap()),
        &orders_scope,
    )
    .unwrap();
    b.try_insert(
        "make_row",
        write::insert("orders").row(doc().set("total", 10).unwrap().set("band", band).unwrap()),
        &orders_scope,
    )
    .unwrap();
    let req = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };

    let err = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .expect_err("a condition no row can answer must be refused");
    assert!(
        matches!(err, BatchError::QueryError { ref code, .. }
            if code.as_deref() == Some("validation")),
        "expected a validation refusal, got {err:?}"
    );
}

/// Runs one op built over `orders` and expects the batch-entry refusal.
async fn assert_refused(add: impl FnOnce(&mut Batch, Rc<dyn FieldResolver>, FilterValue)) {
    let resolver = setup_resolver().await;
    let wire_scope = default_repo_scope(&resolver.db).await;
    let scope = table_scope(&resolver, "orders", &["total", "band"]).await;
    let on_field = cond(
        filter::eq(scope.as_ref(), "total", 5).unwrap(),
        "high",
        "low",
    );
    let mut b = Batch::new();
    b.id(1);
    add(&mut b, scope, on_field);
    let req = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };

    let err = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .expect_err("a value that depends on a row must be refused");
    assert!(
        matches!(err, BatchError::QueryError { ref code, .. }
            if code.as_deref() == Some("validation")),
        "expected a validation refusal, got {err:?}"
    );
}

#[tokio::test]
async fn every_written_surface_refuses_a_value_that_depends_on_a_row() {
    // insert, behind a branch
    assert_refused(|b, scope, on_field| {
        let nested = cond(filter::value_gte(1_i64, 0_i64), on_field, "x");
        b.try_insert(
            "op",
            write::insert("orders").row(doc().set("band", nested).unwrap()),
            &scope,
        )
        .unwrap();
    })
    .await;
    // update.set, inside a function
    assert_refused(|b, scope, on_field| {
        b.try_update(
            "op",
            write::update("orders").scoped(scope).set(
                doc()
                    .set("band", func("strings/lower", [on_field]))
                    .unwrap(),
            ),
        )
        .unwrap();
    })
    .await;
    // upsert value
    assert_refused(|b, scope, on_field| {
        b.try_upsert(
            "op",
            write::upsert("orders")
                .scoped(scope)
                .key(doc().set("total", 1).unwrap())
                .value(doc().set("band", on_field).unwrap()),
        )
        .unwrap();
    })
    .await;
    // insert inside a loop body
    assert_refused(|b, scope, on_field| {
        let mut body = Batch::new();
        body.try_insert(
            "row",
            write::insert("orders").row(doc().set("band", on_field).unwrap()),
            &scope,
        )
        .unwrap();
        let over = FilterValue::Array(vec![FilterValue::Int(1)]);
        b.for_each("op", over, 0, body.build());
    })
    .await;
    // the loop list itself
    assert_refused(|b, _, on_field| {
        let over = FilterValue::Array(vec![on_field]);
        b.for_each("op", over, 0, Batch::new().build());
    })
    .await;
    // a sub-batch bind
    assert_refused(|b, _, on_field| {
        let mut bind = shamir_collections::new_map();
        bind.insert(BindingSlot(0), on_field);
        b.sub_batch("op", Batch::new().build(), bind);
    })
    .await;
    // a call parameter: a bare `$ref` was passed on as null
    assert_refused(|b, scope, _| {
        b.call(
            "op",
            "any_function",
            [val::col(scope.as_ref(), "total").unwrap()],
        );
    })
    .await;
}

#[tokio::test]
async fn written_values_that_need_no_stored_row_are_kept() {
    let resolver = setup_resolver().await;
    let wire_scope = default_repo_scope(&resolver.db).await;
    let fields = ["total", "low", "band", "name"];
    let scope = table_scope(&resolver, "orders", &fields).await;
    let name = || col(scope.as_ref(), "name").unwrap();

    let mut b = Batch::new();
    b.id(1);
    b.try_insert(
        "make_row",
        write::insert("orders").row(
            doc()
                .set("name", "EVE")
                .unwrap()
                // `$ref` to a sibling of the written document.
                .set("low", func("strings/lower", [name()]))
                .unwrap()
                .set("band", cond(filter::value_gte(2_i64, 1_i64), "high", "low"))
                .unwrap(),
        ),
        &scope,
    )
    .unwrap();
    let check = b
        .try_query("check", Query::from("orders").with_scope(Rc::clone(&scope)))
        .unwrap();
    let req = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };

    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
    let row = &resp.results[&OpSlot(check.slot())].records[0];
    for (field, expected) in [("low", "eve"), ("band", "high")] {
        assert_eq!(
            direct_row_str(row, &resolver, "orders", field).await,
            Some(expected.to_owned()),
            "{field}"
        );
    }
}
