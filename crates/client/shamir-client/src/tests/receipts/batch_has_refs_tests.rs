//! Regression tests for `interner_cache_ops::batch_has_refs` (finding 1.4,
//! task #497 — the `@fl` review follow-up: a `$query`/`$param` ref nested
//! inside a `$fn`/`$expr`/`$cond` composite must still be detected, since
//! `execute_with_touch` is a public API accepting an arbitrary caller-built
//! `BatchRequest`, and all three composite constructors are public.

use shamir_collections::TMap;
use shamir_query_types::batch::{BatchOp, BatchRequest, ForEachOp, QueryEntry};
use shamir_query_types::filter::{
    Cond, Filter, FilterExpr, FilterExprOp, FilterValue, FnCall, ValueCompareOp,
};
use shamir_query_types::read::{
    BindingSlot, FieldId, FieldTarget, IdPath, OpSlot, ReadQuery, RefStep, Select, Temporal,
};
use shamir_query_types::write::DeleteOp;
use shamir_query_types::TableRef;

use crate::interner_cache::ops::batch_has_refs;

fn field(field_id: u64) -> FieldTarget {
    FieldTarget::Source(IdPath::new(vec![FieldId::new(field_id).unwrap()]).unwrap())
}

fn read_op(field_id: u64, value: FilterValue) -> BatchOp {
    BatchOp::Read(ReadQuery {
        from: TableRef::new("t"),
        select: Select::all(),
        r#where: Some(Filter::Eq {
            field: field(field_id),
            value,
        }),
        group_by: None,
        order_by: None,
        pagination: Default::default(),
        count_total: false,
        temporal: Temporal::Latest,
        with_version: false,
        explain: false,
    })
}

fn batch_with(op: BatchOp) -> BatchRequest {
    let mut queries = TMap::default();
    queries.insert(
        OpSlot(0),
        QueryEntry {
            op,
            return_result: true,
            abort_on_skip: false,
            after: Vec::new(),
            when: None,
        },
    );
    BatchRequest::default()
        .with_id(0)
        .with_name(None)
        .with_transactional(false)
        .with_isolation(None)
        .with_visibility_wait(None)
        .with_durability(None)
        .with_index_visibility(None)
        .with_queries(queries)
        .with_return_all(true)
        .with_return_only(None)
        .with_limits(Default::default())
        .with_interner_epochs(TMap::default())
        .with_scopes(Vec::new())
}

#[test]
fn flat_query_ref_detected() {
    let op = read_op(
        1,
        FilterValue::QueryRef {
            reference: RefStep {
                op: OpSlot(1),
                steps: Vec::new(),
            },
        },
    );
    assert!(batch_has_refs(&batch_with(op)));
}

#[test]
fn no_refs_is_false() {
    let op = read_op(1, FilterValue::String("alice".into()));
    assert!(!batch_has_refs(&batch_with(op)));
}

#[test]
fn query_ref_nested_in_fn_call_is_detected() {
    // { "$fn": { "name": "COALESCE", "args": [{ "$query": "other" }, null] } }
    let op = read_op(
        1,
        FilterValue::FnCall {
            call: FnCall::complex(
                "COALESCE",
                vec![
                    FilterValue::QueryRef {
                        reference: RefStep {
                            op: OpSlot(1),
                            steps: Vec::new(),
                        },
                    },
                    FilterValue::Null,
                ],
            ),
        },
    );
    assert!(
        batch_has_refs(&batch_with(op)),
        "a $query ref nested inside a $fn call must still be detected — \
         a flat (non-recursing) check would silently reintroduce finding 1.4"
    );
}

#[test]
fn param_ref_nested_in_expr_is_detected() {
    // { "$expr": { "op": "add", "args": [{ "$param": "x" }, 1] } }
    let op = read_op(
        1,
        FilterValue::Expr {
            expr: FilterExpr::new(
                FilterExprOp::Add,
                vec![
                    FilterValue::Param {
                        slot: BindingSlot(0),
                    },
                    FilterValue::Int(1),
                ],
            ),
        },
    );
    assert!(
        batch_has_refs(&batch_with(op)),
        "a $param ref nested inside a $expr must still be detected"
    );
}

#[test]
fn query_ref_nested_in_cond_branches_is_detected() {
    // { "$cond": { "if": <filter>, "then": lit, "else": { "$query": "other" } } }
    let op = read_op(
        1,
        FilterValue::Cond {
            cond: Box::new(Cond::new(
                Filter::Eq {
                    field: field(2),
                    value: FilterValue::Bool(true),
                },
                FilterValue::String("yes".into()),
                FilterValue::QueryRef {
                    reference: RefStep {
                        op: OpSlot(1),
                        steps: Vec::new(),
                    },
                },
            )),
        },
    );
    assert!(
        batch_has_refs(&batch_with(op)),
        "a $query ref nested in a $cond branch must still be detected"
    );
}

#[test]
fn query_ref_nested_in_cond_condition_is_detected() {
    // { "$cond": { "if": { field: { "$query": "other" } }, "then": ..., "else": ... } }
    let op = read_op(
        1,
        FilterValue::Cond {
            cond: Box::new(Cond::new(
                Filter::Eq {
                    field: field(2),
                    value: FilterValue::QueryRef {
                        reference: RefStep {
                            op: OpSlot(1),
                            steps: Vec::new(),
                        },
                    },
                },
                FilterValue::String("yes".into()),
                FilterValue::String("no".into()),
            )),
        },
    );
    assert!(
        batch_has_refs(&batch_with(op)),
        "a $query ref nested in the $cond's own condition filter must still be detected"
    );
}

#[test]
fn delete_where_clause_is_scanned() {
    let op = BatchOp::Delete(DeleteOp {
        delete_from: TableRef::new("t"),
        where_clause: Filter::Eq {
            field: field(3),
            value: FilterValue::QueryRef {
                reference: RefStep {
                    op: OpSlot(1),
                    steps: Vec::new(),
                },
            },
        },
        select: None,
        expected_version: None,
    });
    assert!(batch_has_refs(&batch_with(op)));
}

#[test]
fn rv_client_5212ed16_when_guard_and_foreach_are_scanned() {
    // `when` guard carrying a $query ref: the guard is evaluated against an
    // empty synthetic record and can legally reference an earlier alias's
    // result, so the batch must NOT request id-keyed intermediates.
    let mut queries: TMap<OpSlot, QueryEntry> = TMap::default();
    queries.insert(
        OpSlot(0),
        QueryEntry {
            op: read_op(1, FilterValue::String("alice".into())),
            return_result: true,
            abort_on_skip: false,
            after: Vec::new(),
            when: Some(Filter::Eq {
                field: field(2),
                value: FilterValue::QueryRef {
                    reference: RefStep {
                        op: OpSlot(1),
                        steps: Vec::new(),
                    },
                },
            }),
        },
    );
    let guarded = BatchRequest::default()
        .with_id(0)
        .with_name(None)
        .with_transactional(false)
        .with_isolation(None)
        .with_visibility_wait(None)
        .with_durability(None)
        .with_index_visibility(None)
        .with_queries(queries)
        .with_return_all(true)
        .with_return_only(None)
        .with_limits(Default::default())
        .with_interner_epochs(TMap::default())
        .with_scopes(Vec::new());
    assert!(
        batch_has_refs(&guarded),
        "a $query ref inside a QueryEntry.when guard must be detected — \
         the smart path would otherwise encode the referenced result as opaque IdBytes"
    );

    // ForEach whose `over` is a $query ref: the loop source consumes an
    // earlier alias's result, which must stay name-keyed.
    let body = batch_with(read_op(1, FilterValue::String("x".into())));
    let fe = BatchOp::ForEach(ForEachOp {
        over: FilterValue::QueryRef {
            reference: RefStep {
                op: OpSlot(1),
                steps: Vec::new(),
            },
        },
        bind_row: BindingSlot(0),
        batch: body,
    });
    assert!(
        batch_has_refs(&batch_with(fe)),
        "a ForEach op with a $query-ref `over` (or ref-bearing body) must be detected"
    );
}

#[test]
fn rv_client_236dad0a_valuecompare_operands_are_scanned() {
    let mut q = read_op(1, FilterValue::String("alice".into()));
    let BatchOp::Read(ref mut rq) = q else {
        panic!("read_op builds a Read");
    };
    rq.r#where = Some(Filter::ValueCompare {
        left: FilterValue::QueryRef {
            reference: RefStep {
                op: OpSlot(1),
                steps: Vec::new(),
            },
        },
        cmp: ValueCompareOp::Eq,
        right: FilterValue::Int(1),
    });
    assert!(
        batch_has_refs(&batch_with(q)),
        "a $query ref in either ValueCompare operand must be detected — \
         ValueCompare is the only comparison shape meaningful inside a when guard"
    );
}
