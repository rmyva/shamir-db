//! Tests for the standalone `Conds` builder, the full "kitchen sink"
//! query, and the validating terminal of `build()` (FK1: `try_build` was
//! folded into `build()`, which is now the single fallible terminal).

use std::rc::Rc;

use shamir_query_types::filter::{Filter, FilterValue};
use shamir_query_types::read::{
    FieldId, FieldTarget, IdPath, OrderBy, OrderByItem, OutputSlot, Select, SelectItem,
};

use crate::dict::{DictError, FieldResolver};
use crate::filter::FilterExt;
use crate::query::{Conds, Query, QueryBuildError};

use super::query_tests::assert_wire;

// ── dictionary scope ───────────────────────────────────────────────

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

fn q(table: &str) -> Query {
    Query::from(table).with_scope(scope())
}

fn feq(field: &str, value: impl Into<FilterValue>) -> Filter {
    crate::filter::eq(scope().as_ref(), field, value).expect("field resolved")
}

fn fgt(field: &str, value: impl Into<FilterValue>) -> Filter {
    crate::filter::gt(scope().as_ref(), field, value).expect("field resolved")
}

fn fv(value: impl Into<FilterValue>) -> FilterValue {
    value.into()
}

// ── Conds standalone ───────────────────────────────────────────────

#[test]
fn test_conds_empty() {
    let c = Conds::new();
    assert!(c.into_filter().is_none());
}

#[test]
fn test_conds_single() {
    let c = Conds::with_scope(scope()).where_eq("x", 1);
    let f = c.into_filter().expect("should have filter");
    let expected = feq("x", 1);
    assert_eq!(f, expected);
}

#[test]
fn test_conds_and_chain() {
    let c = Conds::with_scope(scope()).where_eq("x", 1).where_eq("y", 2);
    let f = c.into_filter().expect("should have filter");
    let expected = feq("x", 1).and(feq("y", 2));
    assert_eq!(f, expected);
}

// ── kitchen sink ───────────────────────────────────────────────────

#[test]
fn test_kitchen_sink() {
    // Use where_group (AND-combined) with inner or_where_eq to get the
    // CodeIgniter-style pattern: ...AND (vip OR premium).
    let rq = q("users")
        .select(["id", "name", "age"])
        .distinct()
        .where_eq("status", "active")
        .where_gt("age", 18)
        .where_in("role", ["admin", "mod"])
        .like("name", "Al%")
        .where_group(|g| g.where_eq("vip", true).or_where_eq("premium", true))
        .group_by("city")
        .having(fgt("cnt", 3))
        .order_by_desc("age")
        .order_by_asc("name")
        .limit(20)
        .offset(40)
        .count_total(true)
        .build()
        .unwrap();

    let mut expected = shamir_query_types::read::ReadQuery::new("users");
    expected.select = Select {
        items: vec![
            SelectItem::Field {
                path: src(&["id"]),
                alias: OutputSlot(0),
            },
            SelectItem::Field {
                path: src(&["name"]),
                alias: OutputSlot(1),
            },
            SelectItem::Field {
                path: src(&["age"]),
                alias: OutputSlot(2),
            },
        ],
        distinct: true,
    };
    expected.r#where = Some(Filter::And {
        filters: vec![
            Filter::Eq {
                field: src(&["status"]),
                value: fv("active"),
            },
            Filter::Gt {
                field: src(&["age"]),
                value: fv(18_i64),
            },
            Filter::In {
                field: src(&["role"]),
                values: vec![fv("admin"), fv("mod")],
            },
            Filter::Like {
                field: src(&["name"]),
                pattern: "Al%".to_owned(),
            },
            Filter::Or {
                filters: vec![
                    Filter::Eq {
                        field: src(&["vip"]),
                        value: fv(true),
                    },
                    Filter::Eq {
                        field: src(&["premium"]),
                        value: fv(true),
                    },
                ],
            },
        ],
    });
    expected.group_by = Some(shamir_query_types::read::GroupBy {
        fields: vec![path(&["city"])],
        having: Some(Filter::Gt {
            field: src(&["cnt"]),
            value: fv(3_i64),
        }),
        // FK1 row 6: `city` is not among the three projected fields, so it
        // takes the next slot after them (items.len() == 3).
        output_slots: vec![OutputSlot(3)],
    });
    expected.order_by = Some(OrderBy {
        items: vec![
            OrderByItem::desc(src(&["age"])),
            OrderByItem::asc(src(&["name"])),
        ],
    });
    expected.pagination = shamir_query_types::read::Pagination::LimitOffset {
        limit: Some(20),
        offset: 40,
    };
    expected.count_total = true;

    assert_wire(rq, expected);
}

// ============================================================================
// build() — the validating terminal (FK1: `try_build` folded into `build()`)
// ============================================================================

#[test]
fn build_having_without_group_by_returns_err() {
    let err = q("orders").having(fgt("n", 5)).build().unwrap_err();
    assert_eq!(err, QueryBuildError::HavingWithoutGroupBy);
}

#[test]
fn build_having_with_group_by_ok() {
    let rq = q("orders")
        .group_by("status")
        .having(fgt("n", 5))
        .build()
        .expect("having with group_by must build");
    // Sanity: the group_by + having landed on the wire.
    assert!(rq.group_by.is_some());
}

#[test]
fn unknown_spelling_refuses_build() {
    // The scope must precede the resolving methods (group_by resolves
    // through it during the chain); the empty dictionary refuses "status".
    let err = Query::from("orders")
        .with_scope(Rc::new(crate::dict::LocalFieldDictionary::new()))
        .group_by("status")
        .having(fgt("n", 5))
        .build()
        .unwrap_err();
    assert!(matches!(err, QueryBuildError::Dictionary(_)));
}

#[test]
fn build_page_zero_returns_err() {
    let err = q("items").page(0, 25).build().unwrap_err();
    assert_eq!(err, QueryBuildError::InvalidPage { page: 0 });
}

#[test]
fn build_page_size_zero_returns_err() {
    let err = q("items").page(1, 0).build().unwrap_err();
    assert_eq!(err, QueryBuildError::InvalidPageSize { page_size: 0 });
}

#[test]
fn build_valid_page_ok() {
    let rq = q("items")
        .page(1, 25)
        .build()
        .expect("page=1 page_size>0 must build");
    assert!(matches!(
        rq.pagination,
        shamir_query_types::read::Pagination::Page { .. }
    ));
}
