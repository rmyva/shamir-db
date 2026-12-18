//! Tests for the `Query` builder — every clause type is verified against
//! the exact wire DTO and round-tripped through the canonical numeric
//! msgpack codec (FK1: fields travel as `IdPath`/`FieldTarget`, so the
//! named-text `mpack!` literal shape is replaced by hand-built expected
//! `ReadQuery`s compared after a wire encode/decode round trip — same
//! assertion strength, ID-based grammar).

use std::rc::Rc;

use shamir_query_types::filter::{Filter, FilterValue};
use shamir_query_types::read::{
    FieldId, FieldTarget, GroupBy, IdPath, OrderBy, OrderByItem, OutputSlot, Pagination, ReadQuery,
    Select, SelectItem,
};
use shamir_query_types::write::DVal;
use shamir_types::types::record_id::RecordId;

use crate::dict::{DictError, FieldResolver};
use crate::filter::FilterExt;
use crate::query::Query;
use crate::read::query::QueryBuildError;
use crate::select;

// ── dictionary scope ────────────────────────────────────────────────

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

/// A fresh builder bound to the test dictionary scope (FK1: the scope is an
/// explicit `.with_scope` step — textual spellings refuse without one).
fn q(table: &str) -> Query {
    Query::from(table).with_scope(scope())
}

fn sfield(name: &str) -> SelectItem {
    select::field(scope().as_ref(), name).expect("field resolved")
}

/// Scoped leaf shims for drop-in filters.
fn feq(field: &str, value: impl Into<FilterValue>) -> Filter {
    crate::filter::eq(scope().as_ref(), field, value).expect("field resolved")
}

fn fgt(field: &str, value: impl Into<FilterValue>) -> Filter {
    crate::filter::gt(scope().as_ref(), field, value).expect("field resolved")
}

/// Scoped projection `col`.
fn col(name: &str) -> FilterValue {
    crate::val::col(scope().as_ref(), name).expect("field resolved")
}

// ── helpers ────────────────────────────────────────────────────────

/// Encode through the canonical numeric wire codec, decode back, and assert
/// exact structural equality against the hand-built expected DTO, then
/// re-encode and assert byte-for-byte stability.
pub(super) fn assert_wire(rq: ReadQuery, expected: ReadQuery) {
    let bytes = shamir_query_types::wire::codec::wire_encode(&rq).expect("wire encode");
    let got: ReadQuery = shamir_query_types::wire::codec::wire_decode(&bytes).expect("wire decode");
    assert_eq!(got, expected, "wire shape mismatch");
    let again = shamir_query_types::wire::codec::wire_encode(&got).expect("re-encode");
    assert_eq!(again, bytes, "round-trip mismatch");
}

fn select_items(items: Vec<SelectItem>) -> Select {
    Select {
        items,
        distinct: false,
    }
}

fn feqv(value: impl Into<FilterValue>) -> FilterValue {
    value.into()
}

// ── from / with_repo ───────────────────────────────────────────────

#[test]
fn test_from_default_repo() {
    let rq = q("users").build().unwrap();
    assert_wire(rq, ReadQuery::new("users"));
}

#[test]
fn test_with_repo() {
    let rq = Query::with_repo("analytics", "events")
        .with_scope(scope())
        .build()
        .unwrap();
    assert_wire(rq, ReadQuery::with_repo("analytics", "events"));
}

// ── select (strings) ───────────────────────────────────────────────

#[test]
fn test_select_strings() {
    let rq = q("users").select(["id", "name", "age"]).build().unwrap();
    assert_wire(
        rq,
        ReadQuery::new("users").select(select_items(vec![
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
        ])),
    );
}

// ── select (SelectItem mix) ────────────────────────────────────────

#[test]
fn test_select_items() {
    let rq = q("users")
        .select([
            sfield("name"),
            select::func("strings/upper", [col("name")], 1),
        ])
        .build()
        .unwrap();
    assert_wire(
        rq,
        ReadQuery::new("users").select(select_items(vec![
            SelectItem::Field {
                path: src(&["name"]),
                alias: OutputSlot(0),
            },
            SelectItem::Function {
                name: "strings/upper".to_owned(),
                args: vec![FilterValue::FieldRef {
                    path: src(&["name"]),
                }],
                alias: OutputSlot(1),
            },
        ])),
    );
}

// ── distinct ───────────────────────────────────────────────────────

#[test]
fn test_distinct() {
    let rq = q("users").select(["email"]).distinct().build().unwrap();
    assert_wire(
        rq,
        ReadQuery::new("users").select(Select {
            items: vec![SelectItem::Field {
                path: src(&["email"]),
                alias: OutputSlot(0),
            }],
            distinct: true,
        }),
    );
}

// ── where_eq (single) ──────────────────────────────────────────────

#[test]
fn test_where_eq() {
    let rq = q("users").where_eq("status", "active").build().unwrap();
    assert_wire(
        rq,
        ReadQuery::new("users").filter(Filter::Eq {
            field: src(&["status"]),
            value: feqv("active"),
        }),
    );
}

// ── where_ne ───────────────────────────────────────────────────────

#[test]
fn test_where_ne() {
    let rq = q("users").where_ne("status", "banned").build().unwrap();
    assert_wire(
        rq,
        ReadQuery::new("users").filter(Filter::Ne {
            field: src(&["status"]),
            value: feqv("banned"),
        }),
    );
}

// ── where_gt / gte / lt / lte ──────────────────────────────────────

#[test]
fn test_where_gt() {
    let rq = q("users").where_gt("age", 18).build().unwrap();
    assert_wire(
        rq,
        ReadQuery::new("users").filter(Filter::Gt {
            field: src(&["age"]),
            value: feqv(18_i64),
        }),
    );
}

#[test]
fn test_where_gte() {
    let rq = q("users").where_gte("age", 18).build().unwrap();
    assert_wire(
        rq,
        ReadQuery::new("users").filter(Filter::Gte {
            field: src(&["age"]),
            value: feqv(18_i64),
        }),
    );
}

#[test]
fn test_where_lt() {
    let rq = q("users").where_lt("age", 65).build().unwrap();
    assert_wire(
        rq,
        ReadQuery::new("users").filter(Filter::Lt {
            field: src(&["age"]),
            value: feqv(65_i64),
        }),
    );
}

#[test]
fn test_where_lte() {
    let rq = q("users").where_lte("score", 100).build().unwrap();
    assert_wire(
        rq,
        ReadQuery::new("users").filter(Filter::Lte {
            field: src(&["score"]),
            value: feqv(100_i64),
        }),
    );
}

// ── AND chaining (two where_eq -> And) ─────────────────────────────

#[test]
fn test_and_chaining() {
    let rq = q("users")
        .where_eq("status", "active")
        .where_gt("age", 18)
        .build()
        .unwrap();
    assert_wire(
        rq,
        ReadQuery::new("users").filter(Filter::And {
            filters: vec![
                Filter::Eq {
                    field: src(&["status"]),
                    value: feqv("active"),
                },
                Filter::Gt {
                    field: src(&["age"]),
                    value: feqv(18_i64),
                },
            ],
        }),
    );
}

// ── where_in / where_not_in ────────────────────────────────────────

#[test]
fn test_where_in() {
    let rq = q("users")
        .where_in("role", ["admin", "mod"])
        .build()
        .unwrap();
    assert_wire(
        rq,
        ReadQuery::new("users").filter(Filter::In {
            field: src(&["role"]),
            values: vec![feqv("admin"), feqv("mod")],
        }),
    );
}

#[test]
fn test_where_not_in() {
    let rq = q("users")
        .where_not_in("role", ["banned", "suspended"])
        .build()
        .unwrap();
    assert_wire(
        rq,
        ReadQuery::new("users").filter(Filter::NotIn {
            field: src(&["role"]),
            values: vec![feqv("banned"), feqv("suspended")],
        }),
    );
}

// ── like / ilike / regex ───────────────────────────────────────────

#[test]
fn test_like() {
    let rq = q("users").like("name", "Al%").build().unwrap();
    assert_wire(
        rq,
        ReadQuery::new("users").filter(Filter::Like {
            field: src(&["name"]),
            pattern: "Al%".to_owned(),
        }),
    );
}

#[test]
fn test_ilike() {
    let rq = q("users").ilike("email", "%@GMAIL%").build().unwrap();
    assert_wire(
        rq,
        ReadQuery::new("users").filter(Filter::ILike {
            field: src(&["email"]),
            pattern: "%@GMAIL%".to_owned(),
        }),
    );
}

#[test]
fn test_regex() {
    let rq = q("users").regex("name", "^A.*z$").build().unwrap();
    assert_wire(
        rq,
        ReadQuery::new("users").filter(Filter::Regex {
            field: src(&["name"]),
            pattern: "^A.*z$".to_owned(),
        }),
    );
}

// ── null / existence ───────────────────────────────────────────────

#[test]
fn test_where_null() {
    let rq = q("users").where_null("deleted_at").build().unwrap();
    assert_wire(
        rq,
        ReadQuery::new("users").filter(Filter::IsNull {
            field: src(&["deleted_at"]),
        }),
    );
}

#[test]
fn test_where_not_null() {
    let rq = q("users").where_not_null("email").build().unwrap();
    assert_wire(
        rq,
        ReadQuery::new("users").filter(Filter::IsNotNull {
            field: src(&["email"]),
        }),
    );
}

#[test]
fn test_where_exists() {
    let rq = q("users").where_exists("avatar").build().unwrap();
    assert_wire(
        rq,
        ReadQuery::new("users").filter(Filter::Exists {
            field: src(&["avatar"]),
        }),
    );
}

#[test]
fn test_where_not_exists() {
    let rq = q("users").where_not_exists("temp_flag").build().unwrap();
    assert_wire(
        rq,
        ReadQuery::new("users").filter(Filter::NotExists {
            field: src(&["temp_flag"]),
        }),
    );
}

// ── containment ────────────────────────────────────────────────────

#[test]
fn test_where_contains() {
    let rq = q("posts").where_contains("tags", "rust").build().unwrap();
    assert_wire(
        rq,
        ReadQuery::new("posts").filter(Filter::Contains {
            field: src(&["tags"]),
            value: feqv("rust"),
        }),
    );
}

#[test]
fn test_where_contains_any() {
    let rq = q("posts")
        .where_contains_any("tags", ["rust", "go"])
        .build()
        .unwrap();
    assert_wire(
        rq,
        ReadQuery::new("posts").filter(Filter::ContainsAny {
            field: src(&["tags"]),
            values: vec![feqv("rust"), feqv("go")],
        }),
    );
}

#[test]
fn test_where_contains_all() {
    let rq = q("posts")
        .where_contains_all("tags", ["rust", "async"])
        .build()
        .unwrap();
    assert_wire(
        rq,
        ReadQuery::new("posts").filter(Filter::ContainsAll {
            field: src(&["tags"]),
            values: vec![feqv("rust"), feqv("async")],
        }),
    );
}

// ── between ────────────────────────────────────────────────────────

#[test]
fn test_where_between() {
    let rq = q("users").where_between("age", 18, 65).build().unwrap();
    assert_wire(
        rq,
        ReadQuery::new("users").filter(Filter::Between {
            field: src(&["age"]),
            from: feqv(18_i64),
            to: feqv(65_i64),
        }),
    );
}

// ── fts ────────────────────────────────────────────────────────────

#[test]
fn test_fts() {
    let rq = q("articles")
        .fts("body", "rust async", "match")
        .build()
        .unwrap();
    assert_wire(
        rq,
        ReadQuery::new("articles").filter(Filter::Fts {
            field: src(&["body"]),
            query: "rust async".to_owned(),
            mode: "match".to_owned(),
            limit: None,
        }),
    );
}

// ── where_ (drop-in filter) ───────────────────────────────────────

#[test]
fn test_where_drop_in() {
    let f = feq("x", 1).and(feq("y", 2));
    let rq = q("t").where_(f).build().unwrap();
    assert_wire(
        rq,
        ReadQuery::new("t").filter(Filter::And {
            filters: vec![
                Filter::Eq {
                    field: src(&["x"]),
                    value: feqv(1_i64),
                },
                Filter::Eq {
                    field: src(&["y"]),
                    value: feqv(2_i64),
                },
            ],
        }),
    );
}

// ── or_where_eq ────────────────────────────────────────────────────

#[test]
fn test_or_where_eq() {
    let rq = q("users")
        .where_eq("role", "admin")
        .or_where_eq("role", "superadmin")
        .build()
        .unwrap();
    assert_wire(
        rq,
        ReadQuery::new("users").filter(Filter::Or {
            filters: vec![
                Filter::Eq {
                    field: src(&["role"]),
                    value: feqv("admin"),
                },
                Filter::Eq {
                    field: src(&["role"]),
                    value: feqv("superadmin"),
                },
            ],
        }),
    );
}

// ── or_where_ (drop-in OR) ────────────────────────────────────────

#[test]
fn test_or_where_drop_in() {
    let rq = q("users")
        .where_eq("a", 1)
        .or_where_(feq("b", 2))
        .build()
        .unwrap();
    assert_wire(
        rq,
        ReadQuery::new("users").filter(Filter::Or {
            filters: vec![
                Filter::Eq {
                    field: src(&["a"]),
                    value: feqv(1_i64),
                },
                Filter::Eq {
                    field: src(&["b"]),
                    value: feqv(2_i64),
                },
            ],
        }),
    );
}

// ── where_group (nested AND group) ─────────────────────────────────

#[test]
fn test_where_group() {
    // status = 'active' AND (age > 18 AND age < 65)
    let rq = q("users")
        .where_eq("status", "active")
        .where_group(|g| g.where_gt("age", 18).where_lt("age", 65))
        .build()
        .unwrap();
    assert_wire(
        rq,
        ReadQuery::new("users").filter(Filter::And {
            filters: vec![
                Filter::Eq {
                    field: src(&["status"]),
                    value: feqv("active"),
                },
                Filter::And {
                    filters: vec![
                        Filter::Gt {
                            field: src(&["age"]),
                            value: feqv(18_i64),
                        },
                        Filter::Lt {
                            field: src(&["age"]),
                            value: feqv(65_i64),
                        },
                    ],
                },
            ],
        }),
    );
}

// ── where_group_or (nested OR group) ───────────────────────────────

#[test]
fn test_where_group_or() {
    // status = 'active' OR (role = 'admin' OR vip = true)
    // where_group_or OR-combines the group with the accumulator.
    let rq = q("users")
        .where_eq("status", "active")
        .where_group_or(|g| g.where_eq("role", "admin").or_where_eq("vip", true))
        .build()
        .unwrap();
    assert_wire(
        rq,
        ReadQuery::new("users").filter(Filter::Or {
            filters: vec![
                Filter::Eq {
                    field: src(&["status"]),
                    value: feqv("active"),
                },
                Filter::Or {
                    filters: vec![
                        Filter::Eq {
                            field: src(&["role"]),
                            value: feqv("admin"),
                        },
                        Filter::Eq {
                            field: src(&["vip"]),
                            value: feqv(true),
                        },
                    ],
                },
            ],
        }),
    );
}

#[test]
fn test_where_group_or_codeigniter_pattern() {
    // The CodeIgniter pattern: (status = 'active') AND (role = 'admin' OR vip = true)
    // Use where_group with inner or_where_eq to get AND-combined OR group.
    let rq = q("users")
        .where_eq("status", "active")
        .where_group(|g| g.where_eq("role", "admin").or_where_eq("vip", true))
        .build()
        .unwrap();
    assert_wire(
        rq,
        ReadQuery::new("users").filter(Filter::And {
            filters: vec![
                Filter::Eq {
                    field: src(&["status"]),
                    value: feqv("active"),
                },
                Filter::Or {
                    filters: vec![
                        Filter::Eq {
                            field: src(&["role"]),
                            value: feqv("admin"),
                        },
                        Filter::Eq {
                            field: src(&["vip"]),
                            value: feqv(true),
                        },
                    ],
                },
            ],
        }),
    );
}

// ── group_by ───────────────────────────────────────────────────────

#[test]
fn test_group_by_single() {
    let rq = q("orders")
        .select([sfield("city"), select::count_all(1)])
        .group_by("city")
        .build()
        .unwrap();
    assert_wire(
        rq,
        ReadQuery::new("orders")
            .select(select_items(vec![
                SelectItem::Field {
                    path: src(&["city"]),
                    alias: OutputSlot(0),
                },
                SelectItem::CountAll {
                    alias: OutputSlot(1),
                },
            ]))
            .group_by(GroupBy {
                fields: vec![path(&["city"])],
                having: None,
                output_slots: vec![OutputSlot(0)],
            }),
    );
}

#[test]
fn test_group_by_many() {
    let rq = q("orders")
        .group_by_many(["city", "country"])
        .build()
        .unwrap();
    assert_wire(
        rq,
        ReadQuery::new("orders").group_by(GroupBy {
            fields: vec![path(&["city"]), path(&["country"])],
            having: None,
            // No matching projection: slots continue after the star item.
            output_slots: vec![OutputSlot(1), OutputSlot(2)],
        }),
    );
}

// ── having ─────────────────────────────────────────────────────────

#[test]
fn test_group_by_having() {
    let rq = q("orders")
        .select([sfield("city"), select::count_all(1)])
        .group_by("city")
        .having(fgt("n", 10))
        .build()
        .unwrap();
    assert_wire(
        rq,
        ReadQuery::new("orders")
            .select(select_items(vec![
                SelectItem::Field {
                    path: src(&["city"]),
                    alias: OutputSlot(0),
                },
                SelectItem::CountAll {
                    alias: OutputSlot(1),
                },
            ]))
            .group_by(GroupBy {
                fields: vec![path(&["city"])],
                having: Some(Filter::Gt {
                    field: src(&["n"]),
                    value: feqv(10_i64),
                }),
                output_slots: vec![OutputSlot(0)],
            }),
    );
}

#[test]
fn test_having_without_group_by() {
    // Edge case: having without group_by is a typed refusal (the engine
    // contract requires GROUP BY for HAVING; nothing is silently created).
    let err = q("t").having(fgt("cnt", 5)).build().unwrap_err();
    assert_eq!(err, QueryBuildError::HavingWithoutGroupBy);
}

// ── order_by ───────────────────────────────────────────────────────

#[test]
fn test_order_by_asc() {
    let rq = q("users").order_by_asc("name").build().unwrap();
    assert_wire(
        rq,
        ReadQuery::new("users").order_by(OrderBy::new([OrderByItem::asc(src(&["name"]))])),
    );
}

#[test]
fn test_order_by_desc() {
    let rq = q("users").order_by_desc("age").build().unwrap();
    assert_wire(
        rq,
        ReadQuery::new("users").order_by(OrderBy::new([OrderByItem::desc(src(&["age"]))])),
    );
}

#[test]
fn test_order_by_item_with_nulls() {
    let rq = q("users")
        .order_by(OrderByItem::desc(src(&["score"])).nulls_last())
        .build()
        .unwrap();
    assert_wire(
        rq,
        ReadQuery::new("users").order_by(OrderBy::new([
            OrderByItem::desc(src(&["score"])).nulls_last()
        ])),
    );
}

#[test]
fn test_order_by_multiple() {
    let rq = q("users")
        .order_by_desc("age")
        .order_by_asc("name")
        .build()
        .unwrap();
    assert_wire(
        rq,
        ReadQuery::new("users").order_by(OrderBy::new([
            OrderByItem::desc(src(&["age"])),
            OrderByItem::asc(src(&["name"])),
        ])),
    );
}

// ── limit / offset ─────────────────────────────────────────────────

#[test]
fn test_limit() {
    let rq = q("users").limit(20).build().unwrap();
    assert_wire(
        rq,
        ReadQuery::new("users").pagination(Pagination::LimitOffset {
            limit: Some(20),
            offset: 0,
        }),
    );
}

#[test]
fn test_limit_offset() {
    let rq = q("users").limit(20).offset(40).build().unwrap();
    assert_wire(
        rq,
        ReadQuery::new("users").pagination(Pagination::LimitOffset {
            limit: Some(20),
            offset: 40,
        }),
    );
}

#[test]
fn test_offset_then_limit() {
    // Order-independent: offset then limit still produces LimitOffset.
    let rq = q("users").offset(10).limit(5).build().unwrap();
    assert_wire(
        rq,
        ReadQuery::new("users").pagination(Pagination::LimitOffset {
            limit: Some(5),
            offset: 10,
        }),
    );
}

// ── page ───────────────────────────────────────────────────────────

#[test]
fn test_page() {
    let rq = q("users").page(3, 25).build().unwrap();
    assert_wire(
        rq,
        ReadQuery::new("users").pagination(Pagination::Page {
            page: 3,
            page_size: 25,
        }),
    );
}

// ── count_total ────────────────────────────────────────────────────

#[test]
fn test_count_total() {
    let rq = q("users").count_total(true).build().unwrap();
    let mut expected = ReadQuery::new("users");
    expected.count_total = true;
    assert_wire(rq, expected);
}

// ── From<Query> for ReadQuery ──────────────────────────────────────

#[test]
fn test_into_read_query() {
    let query = q("users").where_eq("id", 1);
    let rq: ReadQuery = query.unwrap_build();
    let expected = q("users").where_eq("id", 1).unwrap_build();
    assert_eq!(rq, expected);
}

// ── keyset (seek) pagination ───────────────────────────────────────

#[test]
fn test_after_with_limit() {
    let rq = q("users")
        .order_by_asc("score")
        .after(vec![DVal::Int(30)], Some(2))
        .build()
        .unwrap();
    assert_wire(
        rq,
        ReadQuery::new("users")
            .order_by(OrderBy::new([OrderByItem::asc(src(&["score"]))]))
            .pagination(Pagination::after_with_id(
                vec![DVal::Int(30)],
                Some(2),
                None,
            )),
    );
}

#[test]
fn test_after_without_limit_omits_limit_key() {
    let rq = q("users")
        .order_by_asc("score")
        .after(vec![DVal::Int(30)], None)
        .build()
        .unwrap();
    assert_wire(
        rq,
        ReadQuery::new("users")
            .order_by(OrderBy::new([OrderByItem::asc(src(&["score"]))]))
            .pagination(Pagination::after_with_id(vec![DVal::Int(30)], None, None)),
    );
}

/// Task #537: `after_with_id(.., None)` must produce the EXACT same wire shape
/// as `after(..)` — the `after_id` key is omitted, so old-client wire bytes
/// are byte-identical.
#[test]
fn test_after_with_id_none_omits_after_id_key() {
    let rq = q("users")
        .order_by_asc("score")
        .after_with_id(vec![DVal::Int(30)], Some(2), None)
        .build()
        .unwrap();
    assert_wire(
        rq,
        ReadQuery::new("users")
            .order_by(OrderBy::new([OrderByItem::asc(src(&["score"]))]))
            .pagination(Pagination::after_with_id(
                vec![DVal::Int(30)],
                Some(2),
                None,
            )),
    );
}

/// Task #537: `after_with_id(.., Some(id))` builds the tie-breaker into the
/// query and round-trips it losslessly through the wire codec.
#[test]
fn test_after_with_id_round_trips_tiebreaker() {
    let id = RecordId::system("last-row-0000");
    let rq = q("users")
        .order_by_asc("score")
        .after_with_id(vec![DVal::Int(30)], Some(2), Some(id))
        .build()
        .unwrap();

    // The builder set the tie-breaker on the pagination.
    assert_eq!(rq.pagination.after_id(), Some(&id));

    // Round-trip through the wire codec preserves it.
    let bytes = shamir_query_types::wire::codec::wire_encode(&rq).expect("wire encode");
    let back: ReadQuery =
        shamir_query_types::wire::codec::wire_decode(&bytes).expect("wire decode");
    assert_eq!(back, rq, "round-trip mismatch");
    assert_eq!(back.pagination.after_id(), Some(&id));
}

// ── dictionary refusals ────────────────────────────────────────────

#[test]
fn unknown_spelling_refuses_build_and_never_mints() {
    // No scope bound: every textual spelling is a typed refusal.
    let err = Query::from("users")
        .where_eq("status", "active")
        .build()
        .unwrap_err();
    assert!(matches!(
        err,
        crate::read::query::QueryBuildError::Dictionary(_)
    ));
}
