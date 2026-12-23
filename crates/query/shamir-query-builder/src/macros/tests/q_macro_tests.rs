//! Tests for the `q!` proc-macro.
//!
//! FK1: `q!` takes `scope; body` — every textual field spelling in the body
//! lowers through the dictionary scope. These tests use a deterministic
//! FNV-1a test dictionary so expected numeric paths are computable.

use crate::batch::Batch;
use crate::dict::{DictError, FieldResolver};
use crate::filter as filter_mod;
use crate::q;
use crate::query::Query;
use crate::select;
use crate::val::{col, func, qref};
use crate::write;
use shamir_query_types::call::CallOp;
use shamir_query_types::filter::{Filter, FilterValue};
use shamir_query_types::read::{FieldId, FieldTarget, IdPath, OpSlot, Pagination, ReadQuery};

// ── deterministic scope ────────────────────────────────────────────

/// Deterministic test dictionary (FNV-1a spelling → stable nonzero id).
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

impl FieldResolver for TestDict {
    fn field(&self, name: &str) -> Result<FieldId, DictError> {
        Ok(fid(name))
    }
}

fn sc() -> std::rc::Rc<dyn FieldResolver> {
    std::rc::Rc::new(TestDict)
}

fn ip(names: &[&str]) -> IdPath {
    IdPath::new(names.iter().map(|n| fid(n)).collect()).expect("nonempty path")
}

fn ft(names: &[&str]) -> FieldTarget {
    FieldTarget::Source(ip(names))
}

// ── scoped filter leaves (unwrap — the scope always resolves) ──────

fn eq_(s: &dyn FieldResolver, f: &str, v: impl Into<FilterValue>) -> Filter {
    filter_mod::eq(s, f, v).expect("field resolved")
}
fn gt_(s: &dyn FieldResolver, f: &str, v: impl Into<FilterValue>) -> Filter {
    filter_mod::gt(s, f, v).expect("field resolved")
}
fn gte_(s: &dyn FieldResolver, f: &str, v: impl Into<FilterValue>) -> Filter {
    filter_mod::gte(s, f, v).expect("field resolved")
}
fn lt_(s: &dyn FieldResolver, f: &str, v: impl Into<FilterValue>) -> Filter {
    filter_mod::lt(s, f, v).expect("field resolved")
}
fn is_null_(s: &dyn FieldResolver, f: &str) -> Filter {
    filter_mod::is_null(s, f).expect("field resolved")
}
fn in_(
    s: &dyn FieldResolver,
    f: &str,
    values: impl IntoIterator<Item = impl Into<FilterValue>>,
) -> Filter {
    filter_mod::in_(s, f, values).expect("field resolved")
}
fn computed_(
    s: &dyn FieldResolver,
    op: &str,
    f: &str,
    cmp: &str,
    v: impl Into<FilterValue>,
) -> Filter {
    filter_mod::computed(s, op, f, cmp, v).expect("field resolved")
}

// ── helpers ────────────────────────────────────────────────────────

fn assert_same_wire(a: &ReadQuery, b: &ReadQuery) {
    // FK1: fields travel as numeric ids — compare through the canonical
    // numeric wire codec (named msgpack refuses FieldId serialization).
    let bytes_a = shamir_query_types::wire::codec::wire_encode(a).expect("encode a");
    let bytes_b = shamir_query_types::wire::codec::wire_encode(b).expect("encode b");
    assert_eq!(bytes_a, bytes_b, "wire bytes differ");
    let ja: ReadQuery = shamir_query_types::wire::codec::wire_decode(&bytes_a).expect("decode a");
    let jb: ReadQuery = shamir_query_types::wire::codec::wire_decode(&bytes_b).expect("decode b");
    assert_eq!(
        ja, jb,
        "wire shape mismatch:\n  left:  {ja:?}\n  right: {jb:?}"
    );
}

fn assert_same_wire_value<T: serde::Serialize + PartialEq + std::fmt::Debug>(a: &T, b: &T) {
    let bytes_a = shamir_query_types::wire::codec::wire_encode(a).expect("encode a");
    let bytes_b = shamir_query_types::wire::codec::wire_encode(b).expect("encode b");
    assert_eq!(bytes_a, bytes_b, "wire bytes differ");
}

#[test]
fn rv_query_builder_macros_3c03a7da_group_order_dotted_paths() {
    let query = q!(sc();
        from t group_by a.b, "odd field" order_by a.b desc, "odd field" asc
    )
    .expect("fields resolve in test scope");
    let group_by = query.group_by.expect("group_by should be present");
    let order_by = query.order_by.expect("order_by should be present");
    assert_eq!(group_by.fields, vec![ip(&["a", "b"]), ip(&["odd field"])]);
    assert_eq!(order_by.items[0].field, ft(&["a", "b"]));
    assert_eq!(order_by.items[1].field, ft(&["odd field"]));
}

#[test]
fn rv_query_builder_macros_002c0148_raw_table_and_field_names_normalize() {
    let query = q!(sc(); from r#users where r#type == 1).expect("fields resolve in test scope");
    assert_eq!(query.from.table, "users");
    assert!(matches!(
        query.r#where,
        Some(shamir_query_types::filter::Filter::Eq { field, .. }) if field == ft(&["type"])
    ));
}

#[test]
fn rv_query_builder_macros_03ba722d_trailing_commas_build_equivalent_query() {
    let from_macro = q!(sc(); from t group_by a, select a, order_by a asc,)
        .expect("fields resolve in test scope");
    let from_builder = Query::from("t")
        .with_scope(sc())
        .group_by("a")
        .select([select::field(sc().as_ref(), "a").expect("field resolves")])
        .order_by_asc("a")
        .build()
        .expect("fields resolve in test scope");
    assert_same_wire(&from_macro, &from_builder);
}

#[test]
fn q_from_only() {
    let from_macro = q!(sc(); from users).expect("builds");
    let from_builder = Query::from("users")
        .with_scope(sc())
        .build()
        .expect("builds");
    assert_same_wire(&from_macro, &from_builder);
}

// ── from with string literal ───────────────────────────────────────

#[test]
fn q_from_string_literal() {
    let from_macro = q!(sc(); from "user_events").expect("builds");
    let from_builder = Query::from("user_events")
        .with_scope(sc())
        .build()
        .expect("builds");
    assert_same_wire(&from_macro, &from_builder);
}

// ── where ──────────────────────────────────────────────────────────

#[test]
fn q_where_simple() {
    let from_macro = q!(sc(); from users where age > 18).expect("builds");
    let from_builder = Query::from("users")
        .with_scope(sc())
        .where_(gt_(sc().as_ref(), "age", 18))
        .build()
        .expect("builds");
    assert_same_wire(&from_macro, &from_builder);
}

// ── select ─────────────────────────────────────────────────────────

#[test]
fn q_select() {
    let from_macro = q!(sc(); from users select id, name, age).expect("builds");
    let from_builder = Query::from("users")
        .with_scope(sc())
        .select([
            select::field(sc().as_ref(), "id").expect("field resolves"),
            select::field(sc().as_ref(), "name").expect("field resolves"),
            select::field(sc().as_ref(), "age").expect("field resolves"),
        ])
        .build()
        .expect("builds");
    assert_same_wire(&from_macro, &from_builder);
}

// ── where + select ─────────────────────────────────────────────────

#[test]
fn q_where_select() {
    let from_macro = q!(sc(); from users where status == "active" select id, name).expect("builds");
    let from_builder = Query::from("users")
        .with_scope(sc())
        .where_(eq_(sc().as_ref(), "status", "active"))
        .select([
            select::field(sc().as_ref(), "id").expect("field resolves"),
            select::field(sc().as_ref(), "name").expect("field resolves"),
        ])
        .build()
        .expect("builds");
    assert_same_wire(&from_macro, &from_builder);
}

// ── group_by ───────────────────────────────────────────────────────

#[test]
fn q_group_by() {
    let from_macro = q!(sc(); from orders group_by city, country).expect("builds");
    let from_builder = Query::from("orders")
        .with_scope(sc())
        .group_by_many(["city", "country"])
        .build()
        .expect("builds");
    assert_same_wire(&from_macro, &from_builder);
}

// ── order_by ───────────────────────────────────────────────────────

#[test]
fn q_order_by() {
    let from_macro = q!(sc(); from users order_by age desc, name asc).expect("builds");
    let from_builder = Query::from("users")
        .with_scope(sc())
        .order_by_desc("age")
        .order_by_asc("name")
        .build()
        .expect("builds");
    assert_same_wire(&from_macro, &from_builder);
}

// ── limit / offset ─────────────────────────────────────────────────

#[test]
fn q_limit() {
    let from_macro = q!(sc(); from users limit 20).expect("builds");
    let from_builder = Query::from("users")
        .with_scope(sc())
        .limit(20)
        .build()
        .expect("builds");
    assert_same_wire(&from_macro, &from_builder);
}

#[test]
fn q_limit_offset() {
    let from_macro = q!(sc(); from users limit 20 offset 40).expect("builds");
    let from_builder = Query::from("users")
        .with_scope(sc())
        .limit(20)
        .offset(40)
        .build()
        .expect("builds");
    assert_same_wire(&from_macro, &from_builder);
}

// ── full spec example ──────────────────────────────────────────────

#[test]
fn q_full_spec() {
    let from_macro = q!(sc();
        from users
        where age > 18
        select id, name
        order_by age desc
        limit 20
    )
    .expect("builds");
    let from_builder = Query::from("users")
        .with_scope(sc())
        .where_(gt_(sc().as_ref(), "age", 18))
        .select([
            select::field(sc().as_ref(), "id").expect("field resolves"),
            select::field(sc().as_ref(), "name").expect("field resolves"),
        ])
        .order_by_desc("age")
        .limit(20)
        .build()
        .expect("builds");
    assert_same_wire(&from_macro, &from_builder);
}

// ── compound where ─────────────────────────────────────────────────

#[test]
fn q_compound_where() {
    let from_macro = q!(sc();
        from users
        where status == "active" && age > 18
        select id, name
    )
    .expect("builds");
    let from_builder = Query::from("users")
        .with_scope(sc())
        .where_(filter_mod::and([
            eq_(sc().as_ref(), "status", "active"),
            gt_(sc().as_ref(), "age", 18),
        ]))
        .select([
            select::field(sc().as_ref(), "id").expect("field resolves"),
            select::field(sc().as_ref(), "name").expect("field resolves"),
        ])
        .build()
        .expect("builds");
    assert_same_wire(&from_macro, &from_builder);
}

// ── wire shape snapshot ─────────────────────────────────────────────

#[test]
fn q_wire_msgpack_snapshot() {
    // FK1: FieldId only serializes under the numeric wire codec, so the
    // shape check round-trips through wire_encode/wire_decode instead of
    // named msgpack, then asserts the lowered numeric where-clause.
    let rq = q!(sc(); from users where age > 18 limit 10).expect("builds");
    let bytes = shamir_query_types::wire::codec::wire_encode(&rq).expect("encode");
    let got: ReadQuery = shamir_query_types::wire::codec::wire_decode(&bytes).expect("decode");
    assert_eq!(got.from.table, "users");
    assert!(matches!(
        got.r#where,
        Some(shamir_query_types::filter::Filter::Gt { field, value })
            if field == ft(&["age"]) && value == FilterValue::Int(18)
    ));
    assert!(matches!(
        got.pagination,
        Pagination::LimitOffset {
            limit: Some(10),
            offset: 0
        }
    ));
}

// ── from repo.table ───────────────────────────────────────────────

#[test]
fn q_from_repo_table() {
    let from_macro = q!(sc(); from main.users).expect("builds");
    let from_builder = Query::with_repo("main", "users")
        .with_scope(sc())
        .build()
        .expect("builds");
    assert_same_wire(&from_macro, &from_builder);
}

// ── select with aliases ───────────────────────────────────────────

#[test]
fn q_select_field_as_alias() {
    let from_macro = q!(sc(); from users select id, name as user_name).expect("builds");
    let from_builder = Query::from("users")
        .with_scope(sc())
        .select([
            select::field(sc().as_ref(), "id").expect("field resolves"),
            select::field(sc().as_ref(), "name").expect("field resolves"),
        ])
        .build()
        .expect("builds");
    assert_same_wire(&from_macro, &from_builder);
}

// ── select * ──────────────────────────────────────────────────────

#[test]
fn q_select_all() {
    let from_macro = q!(sc(); from users select *).expect("builds");
    let from_builder = Query::from("users")
        .with_scope(sc())
        .select([select::all()])
        .build()
        .expect("builds");
    assert_same_wire(&from_macro, &from_builder);
}

// ── count(*) ──────────────────────────────────────────────────────

#[test]
fn q_count_all_with_alias() {
    let from_macro = q!(sc(); from users select count(*) as n).expect("builds");
    let from_builder = Query::from("users")
        .with_scope(sc())
        .select([select::count_all(0)])
        .build()
        .expect("builds");
    assert_same_wire(&from_macro, &from_builder);
}

// ── built-in aggregates ───────────────────────────────────────────

#[test]
fn q_sum_aggregate() {
    let from_macro = q!(sc(); from orders select sum(amount) as total).expect("builds");
    let from_builder = Query::from("orders")
        .with_scope(sc())
        .select([select::sum(sc().as_ref(), "amount", 0).expect("field resolves")])
        .build()
        .expect("builds");
    assert_same_wire(&from_macro, &from_builder);
}

#[test]
fn q_avg_aggregate() {
    let from_macro = q!(sc(); from orders select avg(price) as avg_price).expect("builds");
    let from_builder = Query::from("orders")
        .with_scope(sc())
        .select([select::avg(sc().as_ref(), "price", 0).expect("field resolves")])
        .build()
        .expect("builds");
    assert_same_wire(&from_macro, &from_builder);
}

#[test]
fn q_min_max_aggregate() {
    let from_macro = q!(sc(); from products select min(price) as cheapest, max(price) as priciest)
        .expect("builds");
    let from_builder = Query::from("products")
        .with_scope(sc())
        .select([
            select::min(sc().as_ref(), "price", 0).expect("field resolves"),
            select::max(sc().as_ref(), "price", 0).expect("field resolves"),
        ])
        .build()
        .expect("builds");
    assert_same_wire(&from_macro, &from_builder);
}

#[test]
fn q_count_field_aggregate() {
    let from_macro = q!(sc(); from users select count(email) as email_count).expect("builds");
    let from_builder = Query::from("users")
        .with_scope(sc())
        .select([select::count(sc().as_ref(), "email", 0).expect("field resolves")])
        .build()
        .expect("builds");
    assert_same_wire(&from_macro, &from_builder);
}

// ── agg_fn ────────────────────────────────────────────────────────

#[test]
fn q_agg_fn_median() {
    let from_macro = q!(sc(); from users select agg_fn("median", age) as med).expect("builds");
    let from_builder = Query::from("users")
        .with_scope(sc())
        .select([select::agg_fn(sc().as_ref(), "median", "age", 0).expect("field resolves")])
        .build()
        .expect("builds");
    assert_same_wire(&from_macro, &from_builder);
}

// ── func in select ────────────────────────────────────────────────

#[test]
fn q_func_in_select() {
    let from_macro = q!(sc();
        from users
        select func("strings/upper", [col(sc().as_ref(), "name")?]) as up
    )
    .expect("builds");
    let from_builder = Query::from("users")
        .with_scope(sc())
        .select([select::func(
            "strings/upper",
            [col(sc().as_ref(), "name").expect("field resolves")],
            0,
        )])
        .build()
        .expect("builds");
    assert_same_wire(&from_macro, &from_builder);
}

// ── select distinct ───────────────────────────────────────────────

#[test]
fn q_select_distinct() {
    let from_macro = q!(sc(); from users select distinct name, email).expect("builds");
    let from_builder = Query::from("users")
        .with_scope(sc())
        .select([
            select::field(sc().as_ref(), "name").expect("field resolves"),
            select::field(sc().as_ref(), "email").expect("field resolves"),
        ])
        .distinct()
        .build()
        .expect("builds");
    assert_same_wire(&from_macro, &from_builder);
}

// ── having ────────────────────────────────────────────────────────

#[test]
fn q_having_simple() {
    let from_macro = q!(sc();
        from orders
        group_by city
        having total > 100
        select city
    )
    .expect("builds");
    let from_builder = Query::from("orders")
        .with_scope(sc())
        .group_by_many(["city"])
        .having(gt_(sc().as_ref(), "total", 100))
        .select([select::field(sc().as_ref(), "city").expect("field resolves")])
        .build()
        .expect("builds");
    assert_same_wire(&from_macro, &from_builder);
}

#[test]
fn q_having_complex_filter() {
    let from_macro = q!(sc();
        from orders
        group_by city
        having total > 100 && qty >= 5
        select city, sum(total) as revenue
    )
    .expect("builds");
    let from_builder = Query::from("orders")
        .with_scope(sc())
        .group_by_many(["city"])
        .having(filter_mod::and([
            gt_(sc().as_ref(), "total", 100),
            gte_(sc().as_ref(), "qty", 5),
        ]))
        .select([
            select::field(sc().as_ref(), "city").expect("field resolves"),
            select::sum(sc().as_ref(), "total", 0).expect("field resolves"),
        ])
        .build()
        .expect("builds");
    assert_same_wire(&from_macro, &from_builder);
}

// ── kitchen sink ──────────────────────────────────────────────────

#[test]
fn q_kitchen_sink() {
    let from_macro = q!(sc();
        from main.orders
        where status == "paid" && total > 100
        group_by city
        having total > 50
        select city, sum(total) as revenue, count(*) as n
        order_by revenue desc
        limit 10
        offset 5
    )
    .expect("builds");
    let from_builder = Query::with_repo("main", "orders")
        .with_scope(sc())
        .where_(filter_mod::and([
            eq_(sc().as_ref(), "status", "paid"),
            gt_(sc().as_ref(), "total", 100),
        ]))
        .group_by_many(["city"])
        .having(gt_(sc().as_ref(), "total", 50))
        .select([
            select::field(sc().as_ref(), "city").expect("field resolves"),
            select::sum(sc().as_ref(), "total", 0).expect("field resolves"),
            select::count_all(0),
        ])
        .order_by_desc("revenue")
        .limit(10)
        .offset(5)
        .build()
        .expect("builds");
    assert_same_wire(&from_macro, &from_builder);
}

// ── where with computed predicate ────────────────────────────────

#[test]
fn q_where_computed() {
    let from_macro =
        q!(sc(); from posts where computed("lower", email, "eq", "alice@foo.com")).expect("builds");
    let from_builder = Query::from("posts")
        .with_scope(sc())
        .where_(computed_(
            sc().as_ref(),
            "lower",
            "email",
            "eq",
            "alice@foo.com",
        ))
        .build()
        .expect("builds");
    assert_same_wire(&from_macro, &from_builder);
}

// ── clause order change: select now after having ──────────────────

#[test]
fn q_old_select_position_still_works() {
    // select right after where (before group_by) — should still work
    // as long as there's no group_by/having.
    let from_macro = q!(sc();
        from users
        where age > 18
        select id, name
        order_by age desc
    )
    .expect("builds");
    let from_builder = Query::from("users")
        .with_scope(sc())
        .where_(gt_(sc().as_ref(), "age", 18))
        .select([
            select::field(sc().as_ref(), "id").expect("field resolves"),
            select::field(sc().as_ref(), "name").expect("field resolves"),
        ])
        .order_by_desc("age")
        .build()
        .expect("builds");
    assert_same_wire(&from_macro, &from_builder);
}

// ── dotted select field ───────────────────────────────────────────

#[test]
fn q_select_dotted_field() {
    let from_macro = q!(sc(); from users select address.city as city).expect("builds");
    let from_builder = Query::from("users")
        .with_scope(sc())
        .select([select::field(sc().as_ref(), ["address", "city"]).expect("field resolves")])
        .build()
        .expect("builds");
    assert_same_wire(&from_macro, &from_builder);
}

// ══════════════════════════════════════════════════════════════════
// Write statement tests
// ══════════════════════════════════════════════════════════════════

// ── insert ────────────────────────────────────────────────────────

#[test]
fn q_insert_single_row() {
    let from_macro = q!(sc(); insert into users values {
        "name" => "Alice",
        "age" => 30
    })
    .expect("builds");
    let from_builder = write::insert("users")
        .row(
            write::doc()
                .set("name", "Alice")
                .unwrap()
                .set("age", 30)
                .unwrap(),
        )
        .build(sc().as_ref())
        .expect("builds");
    assert_same_wire_value(&from_macro, &from_builder);
}

#[test]
fn q_insert_multiple_rows() {
    let from_macro = q!(sc(); insert into users values {
        "name" => "Alice",
        "age" => 30
    }, {
        "name" => "Bob",
        "age" => 25
    })
    .expect("builds");
    let from_builder = write::insert("users")
        .row(
            write::doc()
                .set("name", "Alice")
                .unwrap()
                .set("age", 30)
                .unwrap(),
        )
        .row(
            write::doc()
                .set("name", "Bob")
                .unwrap()
                .set("age", 25)
                .unwrap(),
        )
        .build(sc().as_ref())
        .expect("builds");
    assert_same_wire_value(&from_macro, &from_builder);
}

#[test]
fn q_insert_with_computed_field() {
    let from_macro = q!(sc(); insert into users values {
        "email" => "Alice@X.COM",
        "email_norm" => func("strings/lower", [col(sc().as_ref(), "email")?])
    })
    .expect("builds");
    let from_builder = write::insert("users")
        .row(
            write::doc()
                .set("email", "Alice@X.COM")
                .unwrap()
                .set(
                    "email_norm",
                    func(
                        "strings/lower",
                        [col(sc().as_ref(), "email").expect("field resolves")],
                    ),
                )
                .unwrap(),
        )
        .build(sc().as_ref())
        .expect("builds");
    assert_same_wire_value(&from_macro, &from_builder);
}

#[test]
fn q_insert_repo_qualified() {
    let from_macro = q!(sc(); insert into main.users values {
        "name" => "Alice"
    })
    .expect("builds");
    let from_builder = write::Insert::with_repo("main", "users")
        .row(write::doc().set("name", "Alice").unwrap())
        .build(sc().as_ref())
        .expect("builds");
    assert_same_wire_value(&from_macro, &from_builder);
}

// ── update ────────────────────────────────────────────────────────

#[test]
fn q_update_with_complex_where() {
    let from_macro = q!(sc();
        update users set { "tier" => "gold" }
        where total > 1000 && !is_null(email)
    )
    .expect("builds");
    let from_builder = write::update("users")
        .set(write::doc().set("tier", "gold").unwrap())
        .where_(filter_mod::and([
            gt_(sc().as_ref(), "total", 1000),
            filter_mod::not(is_null_(sc().as_ref(), "email")),
        ]))
        .scoped(std::rc::Rc::clone(&sc()))
        .build()
        .expect("builds");
    assert_same_wire_value(&from_macro, &from_builder);
}

#[test]
fn q_update_without_where() {
    let from_macro = q!(sc(); update users set { "active" => false }).expect("builds");
    let from_builder = write::update("users")
        .set(write::doc().set("active", false).unwrap())
        .scoped(std::rc::Rc::clone(&sc()))
        .build()
        .expect("builds");
    assert_same_wire_value(&from_macro, &from_builder);
}

// ── delete ────────────────────────────────────────────────────────

#[test]
fn q_delete_complex_where() {
    let from_macro = q!(sc();
        delete from users
        where status == "deleted" && (in_(role, ["banned"]) || is_null(email)) && age < 18
    )
    .expect("builds");
    let from_builder = write::delete("users")
        .where_(filter_mod::and([
            filter_mod::and([
                eq_(sc().as_ref(), "status", "deleted"),
                filter_mod::or([
                    in_(sc().as_ref(), "role", ["banned"]),
                    is_null_(sc().as_ref(), "email"),
                ]),
            ]),
            lt_(sc().as_ref(), "age", 18),
        ]))
        .build()
        .expect("builds");
    assert_same_wire_value(&from_macro, &from_builder);
}

// ── upsert ────────────────────────────────────────────────────────

#[test]
fn q_upsert_key_value() {
    let from_macro =
        q!(sc(); upsert cache key { "id" => "k1" } value { "v" => 42 }).expect("builds");
    let from_builder = write::upsert("cache")
        .key(write::doc().set("id", "k1").unwrap())
        .value(write::doc().set("v", 42).unwrap())
        .scoped(std::rc::Rc::clone(&sc()))
        .build()
        .expect("builds");
    assert_same_wire_value(&from_macro, &from_builder);
}

// ── batch composition ────────────────────────────────────────────

#[test]
fn q_write_composes_into_batch() {
    let mut batch_macro = Batch::new();
    batch_macro.insert(
        "a",
        q!(sc(); insert into users values { "name" => "Alice" }).expect("builds"),
    );

    let mut batch_builder = Batch::new();
    batch_builder.insert(
        "a",
        write::insert("users")
            .row(write::doc().set("name", "Alice").unwrap())
            .build(sc().as_ref())
            .expect("builds"),
    );

    let bytes_macro =
        shamir_query_types::wire::codec::wire_encode(&batch_macro.build()).expect("encode macro");
    let bytes_builder = shamir_query_types::wire::codec::wire_encode(&batch_builder.build())
        .expect("encode builder");
    assert_eq!(bytes_macro, bytes_builder, "batch composition mismatch");
}

// ══════════════════════════════════════════════════════════════════
// Call statement tests
// ══════════════════════════════════════════════════════════════════

#[test]
fn q_call_builder_and_batch_constructor_wire_parity() {
    let macro_zero: CallOp = q!(sc(); call ping());
    let constructor_zero = CallOp::new("ping", std::iter::empty::<FilterValue>());
    assert_same_wire_value(&macro_zero, &constructor_zero);

    let macro_many: CallOp = q!(sc(); call my_fn(7, "x"));
    let constructor_many = CallOp::new(
        "my_fn",
        [FilterValue::Int(7), FilterValue::String("x".into())],
    );
    assert_same_wire_value(&macro_many, &constructor_many);

    let macro_repo: CallOp = q!(sc(); call archive.my_fn(7, "x"));
    let constructor_repo = CallOp::in_repo(
        "my_fn",
        "archive",
        [FilterValue::Int(7), FilterValue::String("x".into())],
    );
    assert_same_wire_value(&macro_repo, &constructor_repo);

    let mut batch = Batch::new();
    batch.call(
        "many",
        "my_fn",
        [FilterValue::Int(7), FilterValue::String("x".into())],
    );
    let request = batch.build();
    let entry_call = &request.queries[&OpSlot(0)].op;
    let expected_op = shamir_query_types::batch::BatchOp::Call(constructor_many.clone());
    // FK1: BatchOp travels only under the numeric wire codec.
    let bytes_batch =
        shamir_query_types::wire::codec::wire_encode(entry_call).expect("serialize Batch call");
    let bytes_ctor = shamir_query_types::wire::codec::wire_encode(&expected_op)
        .expect("serialize constructor BatchOp");
    assert_eq!(bytes_batch, bytes_ctor);

    let mut empty_batch = Batch::new();
    empty_batch.call("zero", "ping", std::iter::empty::<FilterValue>());
    let empty_request = empty_batch.build();
    let expected_empty = shamir_query_types::batch::BatchOp::Call(constructor_zero.clone());
    assert_eq!(
        shamir_query_types::wire::codec::wire_encode(&empty_request.queries[&OpSlot(0)].op)
            .unwrap(),
        shamir_query_types::wire::codec::wire_encode(&expected_empty).unwrap()
    );

    let mut repo_batch = Batch::new();
    repo_batch.call_in_repo(
        "repo",
        "my_fn",
        "archive",
        [FilterValue::Int(7), FilterValue::String("x".into())],
    );
    let repo_request = repo_batch.build();
    let expected_repo = shamir_query_types::batch::BatchOp::Call(constructor_repo.clone());
    assert_eq!(
        shamir_query_types::wire::codec::wire_encode(&repo_request.queries[&OpSlot(0)].op).unwrap(),
        shamir_query_types::wire::codec::wire_encode(&expected_repo).unwrap()
    );
}

#[test]
fn q_call_ident_name_with_literals() {
    let op: CallOp = q!(sc(); call my_proc(1, "v"));
    assert_eq!(op.call, "my_proc");
    assert_eq!(op.repo, "main");
    assert_eq!(op.params.len(), 2);
    assert_eq!(op.params[0], FilterValue::Int(1));
    assert_eq!(op.params[1], FilterValue::String("v".to_string()));
}

#[test]
fn q_call_string_literal_name() {
    let op: CallOp = q!(sc(); call "reports/daily"(2024, "Q1"));
    assert_eq!(op.call, "reports/daily");
    assert_eq!(op.params.len(), 2);
}

#[test]
fn q_call_no_args() {
    let op: CallOp = q!(sc(); call ping());
    assert_eq!(op.call, "ping");
    assert!(op.params.is_empty());
}

#[test]
fn q_call_wire_msgpack() {
    let op: CallOp = q!(sc(); call my_fn(42, "hello", true));
    // FK1: `CallOp` params may carry numeric ids — assert exact typed
    // equality through the canonical numeric wire codec round trip.
    let expected = CallOp::new(
        "my_fn",
        [
            FilterValue::Int(42),
            FilterValue::String("hello".into()),
            FilterValue::Bool(true),
        ],
    );
    let bytes = shamir_query_types::wire::codec::wire_encode(&op).expect("encode");
    let got: CallOp = shamir_query_types::wire::codec::wire_decode(&bytes).expect("decode");
    assert_eq!(got, expected);
    let again = shamir_query_types::wire::codec::wire_encode(&got).expect("re-encode");
    assert_eq!(bytes, again, "wire encoding must be canonical");
}

#[test]
fn q_call_with_query_ref_expr() {
    let op: CallOp = q!(sc();
        call process(qref(0, sc().as_ref(), [crate::val::NavStepInput::Index(0), crate::val::NavStepInput::Key("id".to_owned())]).expect("qref resolves"), 100)
    );
    assert_eq!(op.call, "process");
    assert_eq!(op.params.len(), 2);
    // First param is a $query ref (numeric op slot + steps) — verify shape.
    assert!(matches!(op.params[0], FilterValue::QueryRef { .. }));
}

#[test]
fn q_call_composes_into_batch() {
    let mut b = Batch::new();
    b.op("p", q!(sc(); call my_proc(1, "x")));
    // FK1: alias `p` maps to declaration-order slot 0; the entry's op must
    // be the typed `Call` with the expected function name.
    let request = b.build();
    let shamir_query_types::batch::BatchOp::Call(call) = &request.queries[&OpSlot(0)].op else {
        panic!(
            "expected a typed Call op, got {:?}",
            request.queries[&OpSlot(0)].op
        );
    };
    assert_eq!(call.call, "my_proc");
}

// ── insert with trailing comma in doc ────────────────────────────

#[test]
fn q_insert_trailing_comma() {
    let from_macro = q!(sc(); insert into users values {
        "name" => "Alice",
        "age" => 30,
    })
    .expect("builds");
    let from_builder = write::insert("users")
        .row(
            write::doc()
                .set("name", "Alice")
                .unwrap()
                .set("age", 30)
                .unwrap(),
        )
        .build(sc().as_ref())
        .expect("builds");
    assert_same_wire_value(&from_macro, &from_builder);
}
