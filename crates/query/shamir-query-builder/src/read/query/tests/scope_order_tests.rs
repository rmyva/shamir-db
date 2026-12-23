//! Task #2387: `Query::with_scope` must not discard clauses accumulated
//! before it — clause placement relative to scope binding is irrelevant.

use std::rc::Rc;

use shamir_query_types::filter::{Filter, FilterValue};
use shamir_query_types::read::{
    FieldId, FieldTarget, GroupBy, IdPath, OrderBy, OrderByItem, OutputSlot, Pagination, ReadQuery,
    Select, SelectItem,
};

use crate::dict::{DictError, FieldResolver};
use crate::query::{Query, QueryBuildError};

use super::query_tests::assert_wire;

/// Deterministic test dictionary: every spelling maps to a stable nonzero
/// `FieldId` (FNV-1a), mirroring a repo-published dump without network I/O.
#[derive(Debug, Clone, Copy, Default)]
struct TestDict;

fn fid(name: &str) -> FieldId {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in name.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    FieldId::new(hash).expect("FNV-1a hash must be nonzero")
}

fn path(segments: &[&str]) -> IdPath {
    IdPath::new(segments.iter().map(|s| fid(s)).collect()).expect("nonempty path")
}

fn src(segments: &[&str]) -> FieldTarget {
    FieldTarget::Source(path(segments))
}

impl FieldResolver for TestDict {
    fn field(&self, name: &str) -> Result<FieldId, DictError> {
        Ok(fid(name))
    }
}

fn scope() -> Rc<dyn FieldResolver> {
    Rc::new(TestDict)
}

fn fv(value: impl Into<FilterValue>) -> FilterValue {
    value.into()
}

// ── where ───────────────────────────────────────────────────────────

#[test]
fn where_eq_before_scope_equals_after_scope() {
    let before = Query::from("users")
        .where_eq("status", "active")
        .with_scope(scope())
        .build()
        .expect("where_eq before with_scope must build");
    let after = Query::from("users")
        .with_scope(scope())
        .where_eq("status", "active")
        .build()
        .expect("where_eq after with_scope must build");
    assert_eq!(before, after);
    assert_wire(
        before,
        ReadQuery::new("users").filter(Filter::Eq {
            field: src(&["status"]),
            value: fv("active"),
        }),
    );
}

#[test]
fn prebuilt_filter_before_scope_equals_after_scope() {
    let filter = || crate::filter::eq(scope().as_ref(), "x", 1).expect("field resolved");
    let before = Query::from("t")
        .where_(filter())
        .with_scope(scope())
        .build()
        .expect("where_ before with_scope must build");
    let after = Query::from("t")
        .with_scope(scope())
        .where_(filter())
        .build()
        .expect("where_ after with_scope must build");
    assert_eq!(before, after);
    assert_wire(
        before,
        ReadQuery::new("t").filter(Filter::Eq {
            field: src(&["x"]),
            value: fv(1_i64),
        }),
    );
}

#[test]
fn where_group_before_scope_equals_after_scope() {
    let before = Query::from("users")
        .where_eq("status", "active")
        .where_group(|g| g.where_gt("age", 18).where_lt("age", 65))
        .with_scope(scope())
        .build()
        .expect("where_group before with_scope must build");
    let after = Query::from("users")
        .with_scope(scope())
        .where_eq("status", "active")
        .where_group(|g| g.where_gt("age", 18).where_lt("age", 65))
        .build()
        .expect("where_group after with_scope must build");
    assert_eq!(before, after);
    assert_wire(
        before,
        ReadQuery::new("users").filter(Filter::And {
            filters: vec![
                Filter::Eq {
                    field: src(&["status"]),
                    value: fv("active"),
                },
                Filter::And {
                    filters: vec![
                        Filter::Gt {
                            field: src(&["age"]),
                            value: fv(18_i64),
                        },
                        Filter::Lt {
                            field: src(&["age"]),
                            value: fv(65_i64),
                        },
                    ],
                },
            ],
        }),
    );
}

// ── select ──────────────────────────────────────────────────────────

#[test]
fn select_before_scope_equals_after_scope() {
    let before = Query::from("users")
        .select(["id", "name"])
        .with_scope(scope())
        .build()
        .expect("select before with_scope must build");
    let after = Query::from("users")
        .with_scope(scope())
        .select(["id", "name"])
        .build()
        .expect("select after with_scope must build");
    assert_eq!(before, after);
    assert_wire(
        before,
        ReadQuery::new("users").select(Select {
            items: vec![
                SelectItem::Field {
                    path: src(&["id"]),
                    alias: OutputSlot(0),
                },
                SelectItem::Field {
                    path: src(&["name"]),
                    alias: OutputSlot(1),
                },
            ],
            distinct: false,
        }),
    );
}

#[test]
fn select_distinct_before_scope_equals_after_scope() {
    let before = Query::from("users")
        .select(["email"])
        .distinct()
        .with_scope(scope())
        .build()
        .expect("select+distinct before with_scope must build");
    let after = Query::from("users")
        .distinct()
        .select(["email"])
        .with_scope(scope())
        .build()
        .expect("distinct+select before with_scope must build");
    assert_eq!(before, after);
    assert!(before.select.distinct);
    assert_eq!(before.select.items.len(), 1);
}

// ── order_by ────────────────────────────────────────────────────────

#[test]
fn order_by_before_scope_equals_after_scope() {
    let before = Query::from("users")
        .order_by_asc("name")
        .order_by_desc("age")
        .with_scope(scope())
        .build()
        .expect("order_by before with_scope must build");
    let after = Query::from("users")
        .with_scope(scope())
        .order_by_asc("name")
        .order_by_desc("age")
        .build()
        .expect("order_by after with_scope must build");
    assert_eq!(before, after);
    assert_wire(
        before,
        ReadQuery::new("users").order_by(OrderBy::new([
            OrderByItem::asc(src(&["name"])),
            OrderByItem::desc(src(&["age"])),
        ])),
    );
}

#[test]
fn prebuilt_order_item_before_scope_equals_after_scope() {
    let item = || OrderByItem::desc(src(&["score"])).nulls_last();
    let before = Query::from("users")
        .order_by(item())
        .with_scope(scope())
        .build()
        .expect("order_by item before with_scope must build");
    let after = Query::from("users")
        .with_scope(scope())
        .order_by(item())
        .build()
        .expect("order_by item after with_scope must build");
    assert_eq!(before, after);
    assert_wire(
        before,
        ReadQuery::new("users").order_by(OrderBy::new([item()])),
    );
}

// ── limit ───────────────────────────────────────────────────────────

#[test]
fn limit_before_scope_equals_after_scope() {
    let before = Query::from("users")
        .limit(20)
        .with_scope(scope())
        .build()
        .expect("limit before with_scope must build");
    let after = Query::from("users")
        .with_scope(scope())
        .limit(20)
        .build()
        .expect("limit after with_scope must build");
    assert_eq!(before, after);
    assert_eq!(
        before.pagination,
        Pagination::LimitOffset {
            limit: Some(20),
            offset: 0,
        }
    );
    assert_wire(
        before,
        ReadQuery::new("users").pagination(Pagination::LimitOffset {
            limit: Some(20),
            offset: 0,
        }),
    );
}

// ── group_by ────────────────────────────────────────────────────────

#[test]
fn group_by_before_scope_equals_after_scope() {
    let before = Query::from("orders")
        .group_by("city")
        .with_scope(scope())
        .build()
        .expect("group_by before with_scope must build");
    let after = Query::from("orders")
        .with_scope(scope())
        .group_by("city")
        .build()
        .expect("group_by after with_scope must build");
    assert_eq!(before, after);
    assert_wire(
        before,
        ReadQuery::new("orders").group_by(GroupBy {
            fields: vec![path(&["city"])],
            having: None,
            output_slots: vec![OutputSlot(1)],
        }),
    );
}

// ── full chain ──────────────────────────────────────────────────────

#[test]
fn full_chain_before_scope_equals_after_scope() {
    let before = Query::from("users")
        .select(["id", "name"])
        .where_eq("status", "active")
        .where_gt("age", 18)
        .group_by("name")
        .order_by_asc("name")
        .limit(10)
        .with_scope(scope())
        .build()
        .expect("chain before with_scope must build");
    let after = Query::from("users")
        .with_scope(scope())
        .select(["id", "name"])
        .where_eq("status", "active")
        .where_gt("age", 18)
        .group_by("name")
        .order_by_asc("name")
        .limit(10)
        .build()
        .expect("chain after with_scope must build");
    assert_eq!(before, after);
    assert!(before.r#where.is_some());
    assert_eq!(before.select.items.len(), 2);
    assert!(before.group_by.is_some());
    assert!(before.order_by.is_some());
    assert_eq!(
        before.pagination,
        Pagination::LimitOffset {
            limit: Some(10),
            offset: 0,
        }
    );
}

// ── refusals still surface ──────────────────────────────────────────

#[test]
fn unknown_spelling_still_refuses_when_scope_follows_clause() {
    let err = Query::from("users")
        .where_eq("status", "active")
        .with_scope(Rc::new(crate::dict::LocalFieldDictionary::new()))
        .build()
        .unwrap_err();
    assert!(matches!(err, QueryBuildError::Dictionary(_)));
}

#[test]
fn select_unknown_spelling_refuses_when_scope_follows() {
    let err = Query::from("users")
        .select(["missing"])
        .with_scope(Rc::new(crate::dict::LocalFieldDictionary::new()))
        .build()
        .unwrap_err();
    assert!(matches!(err, QueryBuildError::Dictionary(_)));
}

#[test]
fn clause_before_scope_without_any_scope_still_refuses() {
    let err = Query::from("users")
        .where_eq("status", "active")
        .build()
        .unwrap_err();
    assert!(matches!(err, QueryBuildError::Dictionary(_)));
}
