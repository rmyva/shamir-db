//! One condition, one answer: random single and transactional writes go to an
//! indexed table and to a plain one, and after each step every condition must
//! pick the same rows through an index and by a scan.
//!
//! Without its index `fts` compares words literally, so for text the scan side
//! is the same table asked for `not(not(fts))`, which no index answers.

use std::collections::BTreeMap;

use shamir_db::engine::repo::repo_types::BoxRepoFactory;
use shamir_db::engine::repo::RepoConfig;
use shamir_db::engine::table::TableConfig;
use shamir_db::query::batch::{BatchRequest, BatchResponse};
use shamir_db::ShamirDb;
use shamir_query_builder::batch::{Batch, Handle};
use shamir_query_builder::write::{delete, doc, insert, update, Doc};
use shamir_query_builder::{ddl, filter as qf, Query};
use shamir_query_types::filter::{Filter, FilterValue};
use shamir_query_types::read::{OpSlot, OrderDirection, QueryRecord, ReadQuery};
use shamir_query_types::write::DVal;

use crate::row_util::{self, ScopeFieldIds};
use crate::scope_util::{self, field_scope, RepoScope};

const SEED: u64 = 0x2518;
const STEPS: usize = 80;
const BIG: u64 = 1 << 63;
const PAGE: u64 = 2;

/// SplitMix64.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) % n as u64) as usize
    }
}

fn text(value: &str) -> DVal {
    DVal::String(value.to_string())
}

/// A value of `field`; `None` leaves it out of the row.
fn value(rng: &mut Rng, field: &str) -> Option<DVal> {
    let pool = match field {
        "tag" => vec![
            DVal::Int(1),
            DVal::Float(1.0),
            DVal::Float(2.5),
            text("1"),
            text("a"),
            DVal::Bool(true),
            DVal::Null,
            DVal::Uint(BIG),
            text("9223372036854775808"),
        ],
        "num" => vec![
            DVal::Int(-1),
            DVal::Int(0),
            DVal::Int(5),
            DVal::Float(5.0),
            DVal::Float(5.5),
            text("5"),
            text("x"),
            DVal::Bool(true),
            DVal::Null,
            DVal::Uint(BIG),
            text("9223372036854775808"),
        ],
        "name" => vec![
            text("Ann"),
            text("ann"),
            text("BOB"),
            DVal::Int(5),
            DVal::Null,
        ],
        _ => {
            const WORDS: [&str; 6] = ["captain", "captains", "sea", "seas", "running", "run"];
            let words: Vec<&str> = (0..rng.below(4))
                .map(|_| WORDS[rng.below(WORDS.len())])
                .collect();
            vec![text(&words.join(" ")), DVal::Int(3), DVal::Null]
        }
    };
    let at = rng.below(pool.len() + 1);
    pool.into_iter().nth(at)
}

fn row(rng: &mut Rng, k: i64) -> Doc {
    let mut row = doc().set_dval("k", DVal::Int(k));
    for field in ["tag", "num", "name", "body"] {
        if let Some(value) = value(rng, field) {
            row = row.set_dval(field, value);
        }
    }
    row
}

fn conditions(scope: &RepoScope, k: i64) -> Vec<Filter> {
    let s = scope.resolver.as_ref();
    let mut all = Vec::new();
    for tag in [
        FilterValue::Int(1),
        FilterValue::Float(1.0),
        FilterValue::String("1".into()),
        FilterValue::String("a".into()),
        FilterValue::Bool(true),
        FilterValue::Null,
        FilterValue::String("9223372036854775808".into()),
        FilterValue::String("9_223_372_036_854_775_808".into()),
    ] {
        all.push(qf::eq(s, "tag", tag).unwrap());
    }
    let either = [FilterValue::Int(1), FilterValue::String("a".into())];
    all.push(qf::in_(s, "tag", either).unwrap());
    all.push(qf::eq(s, "num", 5).unwrap());
    all.push(qf::eq(s, "num", "5").unwrap());
    all.push(qf::gt(s, "num", 0).unwrap());
    all.push(qf::gte(s, "num", 5).unwrap());
    all.push(qf::lt(s, "num", 5.5).unwrap());
    all.push(qf::lte(s, "num", "x").unwrap());
    all.push(qf::gt(s, "num", "a").unwrap());
    for name in [
        FilterValue::String("ann".into()),
        FilterValue::String("bob".into()),
        FilterValue::Null,
    ] {
        all.push(qf::computed(s, "lower", "name", "eq", name).unwrap());
    }
    // `num` has a sorted index only, `k` a unique one only.
    for num in [
        FilterValue::Float(5.0),
        FilterValue::Bool(true),
        FilterValue::Null,
        FilterValue::String("x".into()),
        FilterValue::String("9223372036854775808".into()),
    ] {
        all.push(qf::eq(s, "num", num).unwrap());
    }
    let either = [FilterValue::Int(0), FilterValue::String("5".into())];
    all.push(qf::in_(s, "num", either).unwrap());
    all.push(qf::in_(s, "k", [k, k + 1]).unwrap());
    // Two bounds, also of types that compare with nothing in common.
    for (low, high) in [
        (FilterValue::Int(0), FilterValue::Float(5.5)),
        (FilterValue::Int(5), FilterValue::Int(0)),
        (FilterValue::Int(0), FilterValue::String("x".into())),
    ] {
        all.push(qf::and([
            qf::gte(s, "num", low).unwrap(),
            qf::lt(s, "num", high).unwrap(),
        ]));
    }
    all.push(qf::and([
        qf::gt(s, "num", -1).unwrap(),
        qf::gt(s, "num", 0).unwrap(),
        qf::lte(s, "num", 5).unwrap(),
        qf::lte(s, "num", 9).unwrap(),
    ]));
    // Prefixes over the sorted index, also of texts of integers.
    for pattern in ["x%", "9%", "5", "9223372036854775_0%", "%x"] {
        all.push(qf::like(s, "num", pattern).unwrap());
    }
    all.push(qf::and([
        qf::like(s, "num", "9%").unwrap(),
        qf::gt(s, "num", "9").unwrap(),
    ]));
    // `or` of indexed branches, and one with a branch no index answers.
    all.push(qf::or([
        qf::eq(s, "tag", 1).unwrap(),
        qf::lt(s, "num", 0).unwrap(),
    ]));
    all.push(qf::or([
        qf::eq(s, "k", k).unwrap(),
        qf::like(s, "num", "x%").unwrap(),
        qf::or([
            qf::eq(s, "tag", "a").unwrap(),
            qf::between(s, "num", 5, 6).unwrap(),
        ]),
    ]));
    all.push(qf::or([
        qf::eq(s, "tag", 1).unwrap(),
        qf::eq(s, "name", "ann").unwrap(),
    ]));
    all.push(qf::eq(s, "k", k).unwrap());
    all.push(qf::and([
        qf::eq(s, "tag", 1).unwrap(),
        qf::gt(s, "num", 0).unwrap(),
    ]));
    all
}

fn text_conditions(scope: &RepoScope) -> Vec<Filter> {
    let s = scope.resolver.as_ref();
    let words = |query: &str, mode: &str| qf::fts(s, "body", query, mode).unwrap();
    vec![
        words("captains", "and"),
        words("running seas", "or"),
        words("captain sea", "and"),
        qf::and([words("captains", "and"), qf::eq(s, "tag", 1).unwrap()]),
    ]
}

/// The same condition in a shape only a scan answers.
fn scanned(filter: Filter) -> Filter {
    qf::not(qf::not(filter))
}

fn batch(scope: &RepoScope) -> Batch {
    let mut b = Batch::new();
    b.id(1);
    b.scopes([scope.scope.clone()]);
    b
}

async fn exec(shamir: &ShamirDb, b: Batch) -> BatchResponse {
    let request: BatchRequest = b.try_build().expect("batch request encoding");
    shamir.execute("testdb", &request).await.unwrap()
}

/// The rows `filter` picks (all without one), each as its sorted fields, by `k`.
async fn rows(
    shamir: &ShamirDb,
    scope: &RepoScope,
    table: &str,
    filter: Option<Filter>,
) -> BTreeMap<i64, Vec<String>> {
    let mut query = Query::from(table).build().unwrap();
    query.r#where = filter;
    fetch(shamir, scope, query).await
}

/// The `k` of the first rows by `num`, in order.
async fn first_by_num(
    shamir: &ShamirDb,
    scope: &RepoScope,
    table: &str,
    direction: OrderDirection,
) -> Vec<i64> {
    let query = Query::from(table)
        .with_scope(scope.resolver.clone())
        .limit(PAGE + 3);
    let query = match direction {
        OrderDirection::Asc => query.order_by_asc("num"),
        OrderDirection::Desc => query.order_by_desc("num"),
    };
    let mut b = batch(scope);
    b.query("q", query.build().unwrap());
    let response = exec(shamir, b).await;
    response.results[&OpSlot(0)]
        .records
        .iter()
        .map(|record| row_util::row_get_i64(record, scope.field_id("k")).expect("row without k"))
        .collect()
}

/// The first `limit` rows of the indexed table that `filter` picks.
async fn first_rows(
    shamir: &ShamirDb,
    scope: &RepoScope,
    filter: Filter,
    limit: u64,
) -> BTreeMap<i64, Vec<String>> {
    let mut query = Query::from("ix").limit(limit).build().unwrap();
    query.r#where = Some(filter);
    fetch(shamir, scope, query).await
}

async fn fetch(
    shamir: &ShamirDb,
    scope: &RepoScope,
    query: ReadQuery,
) -> BTreeMap<i64, Vec<String>> {
    let mut b = batch(scope);
    b.query("q", query);
    let response = exec(shamir, b).await;
    response.results[&OpSlot(0)]
        .records
        .iter()
        .map(|record| {
            let k = row_util::row_get_i64(record, scope.field_id("k")).expect("row without k");
            let QueryRecord::Full(DVal::Map(map), _) = record else {
                panic!("row is not a document: {record:?}")
            };
            let mut fields: Vec<String> = map
                .iter()
                .map(|(id, value)| format!("{id:?}={value:?}"))
                .collect();
            fields.sort();
            (k, fields)
        })
        .collect()
}

async fn setup() -> (ShamirDb, RepoScope) {
    let shamir = ShamirDb::init_memory().await.unwrap();
    let db = shamir.create_db("testdb").await.expect("create_db");
    let repo = RepoConfig::new("main", BoxRepoFactory::in_memory())
        .add_table(TableConfig::new("ix"))
        .add_table(TableConfig::new("plain"));
    db.add_repo(repo).await.unwrap();
    let scope = field_scope(
        &shamir,
        "testdb",
        "main",
        &["k", "tag", "num", "name", "body"],
    )
    .await;
    let s = scope.resolver.as_ref();
    let indexes = [
        ddl::create_index("by_k", "ix").field("k").unique(),
        ddl::create_index("by_tag", "ix").field("tag"),
        ddl::create_index("by_num", "ix").field("num").sorted(),
        ddl::create_index("by_name", "ix")
            .field("name")
            .index_type("functional")
            .functional_op("lower"),
        ddl::create_index("by_body", "ix")
            .field("body")
            .index_type("fts")
            .fts_tokenizer("stemmed_en"),
    ];
    for index in indexes {
        let mut b = batch(&scope);
        b.create_index("mk", index.build(s).unwrap());
        exec(&shamir, b).await;
    }
    (shamir, scope)
}

enum Write {
    Insert(Vec<Doc>),
    Update(Filter, Doc),
    Delete(Filter),
}

/// Register `write` on `table` behind `after`, so a batch keeps its order.
fn add(
    b: &mut Batch,
    scope: &scope_util::RepoScope,
    alias: String,
    table: &str,
    write: &Write,
    after: Option<&Handle>,
) -> Handle {
    let after: Vec<&Handle> = after.into_iter().collect();
    match write {
        Write::Insert(rows) => {
            let op = insert(table).rows(rows.clone());
            b.insert_after(alias, op.build(scope.resolver.as_ref()).unwrap(), &after)
        }
        Write::Update(filter, set) => {
            let op = update(table)
                .scoped(scope.resolver.clone())
                .where_(filter.clone())
                .set(set.clone());
            b.update_after(alias, op.build().unwrap(), &after)
        }
        Write::Delete(filter) => {
            let op = delete(table).where_(filter.clone());
            b.delete_after(alias, op.build().unwrap(), &after)
        }
    }
}

fn change(rng: &mut Rng) -> Doc {
    let field = ["tag", "num", "name", "body"][rng.below(4)];
    doc().set_dval(field, value(rng, field).unwrap_or(DVal::Null))
}

#[tokio::test]
async fn every_condition_answers_alike_with_and_without_an_index() {
    let (shamir, scope) = setup().await;
    let mut rng = Rng(SEED);
    let mut next_k = 0i64;

    for step in 0..STEPS {
        let transactional = rng.below(2) == 0;
        let mut b = batch(&scope);
        if transactional {
            b.transactional();
        }

        if step > 4 && rng.below(5) == 0 {
            // A write picked by text: the plain table gets the rows the index
            // showed for it.
            let filters = text_conditions(&scope);
            let filter = filters[rng.below(filters.len())].clone();
            let shown: Vec<i64> = rows(&shamir, &scope, "ix", Some(filter.clone()))
                .await
                .into_keys()
                .collect();
            let by_key =
                (!shown.is_empty()).then(|| qf::in_(scope.resolver.as_ref(), "k", shown).unwrap());
            let set = change(&mut rng);
            let (on_ix, on_plain) = if rng.below(2) == 0 {
                (Write::Delete(scanned(filter)), by_key.map(Write::Delete))
            } else {
                (
                    Write::Update(filter, set.clone()),
                    by_key.map(|f| Write::Update(f, set)),
                )
            };
            add(&mut b, &scope, "ix".into(), "ix", &on_ix, None);
            if let Some(on_plain) = on_plain {
                add(&mut b, &scope, "plain".into(), "plain", &on_plain, None);
            }
        } else {
            let mut last: Option<Handle> = None;
            for op in 0..1 + rng.below(if transactional { 3 } else { 1 }) {
                let filters = conditions(&scope, rng.below(next_k as usize + 1) as i64);
                let filter = filters[rng.below(filters.len())].clone();
                let write = match if step < 4 { 0 } else { rng.below(4) } {
                    0 | 1 => Write::Insert(
                        (0..1 + rng.below(3))
                            .map(|_| {
                                next_k += 1;
                                row(&mut rng, next_k)
                            })
                            .collect(),
                    ),
                    2 => Write::Update(filter, change(&mut rng)),
                    _ => Write::Delete(filter),
                };
                for table in ["ix", "plain"] {
                    let alias = format!("{table}{op}");
                    last = Some(add(&mut b, &scope, alias, table, &write, last.as_ref()));
                }
            }
        }
        exec(&shamir, b).await;

        let context = format!("seed {SEED:#x}, step {step}, transactional {transactional}");
        assert_eq!(
            rows(&shamir, &scope, "ix", None).await,
            rows(&shamir, &scope, "plain", None).await,
            "{context}: a write picked other rows"
        );
        for filter in conditions(&scope, rng.below(next_k as usize + 1) as i64) {
            let indexed = rows(&shamir, &scope, "ix", Some(filter.clone())).await;
            let scan = rows(&shamir, &scope, "plain", Some(filter.clone())).await;
            assert_eq!(indexed, scan, "{context}, condition {filter:?}");
            // A page is a part of the answer, of the size asked for.
            let page = first_rows(&shamir, &scope, filter.clone(), PAGE).await;
            assert_eq!(
                page.len(),
                scan.len().min(PAGE as usize),
                "{context}, condition {filter:?}"
            );
            for (k, row) in &page {
                assert_eq!(scan.get(k), Some(row), "{context}, condition {filter:?}");
            }
        }
        for direction in [OrderDirection::Asc, OrderDirection::Desc] {
            let indexed = first_by_num(&shamir, &scope, "ix", direction).await;
            let scan = first_by_num(&shamir, &scope, "plain", direction).await;
            assert_eq!(indexed, scan, "{context}, order by num {direction:?}");
        }
        for filter in text_conditions(&scope) {
            let indexed = rows(&shamir, &scope, "ix", Some(filter.clone())).await;
            let scan = rows(&shamir, &scope, "ix", Some(scanned(filter.clone()))).await;
            assert_eq!(indexed, scan, "{context}, condition {filter:?}");
        }
    }
}
