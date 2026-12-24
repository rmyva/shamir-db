//! Text search next to other conditions: the index decides which rows match
//! the words, the other conditions filter, the best match stays first.

use std::sync::Arc;

use shamir_engine_query::query::filter::FilterContext;
use shamir_engine_query::query::read::{PlanType, QueryResult};
use shamir_query_builder::write::field_dictionary::{FieldResolver, LocalFieldDictionary};
use shamir_query_builder::{ddl, filter as qf, Query};
use shamir_query_types::batch::BatchOp;
use shamir_query_types::filter::Filter;
use shamir_query_types::read::FieldId;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_types::types::common::new_map;
use shamir_types::types::value::{InnerValue, QueryValue};

use crate::TableManager;

const FIELDS: [&str; 3] = ["about", "title", "lang"];

type Rows<'a> = &'a [(&'a str, &'a str, &'a str)];

/// Written forms differ, stems do not: a literal comparison finds none of them.
const BOOKS: Rows<'static> = &[
    (
        "once",
        "a captain and a very long tale about the open sea",
        "en",
    ),
    ("twice", "captain captain", "en"),
    ("other", "captain captain captain", "ru"),
    ("none", "two years alone by a pond", "en"),
];

async fn table(rows: Rows<'_>) -> TableManager {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let table = TableManager::create("books".into(), data, info)
        .await
        .unwrap();
    for (title, about, lang) in rows {
        let interner = table.interner().get().await.unwrap();
        let mut row = new_map();
        for (name, value) in FIELDS.into_iter().zip([about, title, lang]) {
            row.insert(
                interner.touch_ind(name).unwrap().into_key(),
                InnerValue::Str((*value).into()),
            );
        }
        table.interner().persist().await.unwrap();
        table.insert(&InnerValue::Map(row)).await.unwrap();
    }
    table
}

async fn scope(table: &TableManager) -> std::rc::Rc<LocalFieldDictionary> {
    let interner = table.interner().get().await.unwrap();
    let pairs: Vec<(&str, FieldId)> = FIELDS
        .iter()
        .map(|name| {
            let id = interner.get_ind(name).expect("fixture field interned").id();
            (*name, FieldId::new(id).expect("nonzero id"))
        })
        .collect();
    std::rc::Rc::new(LocalFieldDictionary::from_pairs(pairs).unwrap())
}

async fn text_index(table: &TableManager, name: &str, field: &str) {
    let scope = scope(table).await;
    let BatchOp::CreateIndex(op) = ddl::create_index(name, "books")
        .field(field)
        .index_type("fts")
        .fts_tokenizer("stemmed_en")
        .build(&*scope)
        .unwrap()
    else {
        panic!("expected CREATE INDEX")
    };
    table.create_index_v2(&op).await.unwrap();
}

async fn run(table: &TableManager, query: Query, filter: Filter) -> QueryResult {
    let interner = table.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);
    let mut query = query.build().unwrap();
    query.r#where = Some(filter);
    table.read(&query, &ctx).await.unwrap()
}

fn titles(result: &QueryResult) -> Vec<String> {
    result
        .records
        .iter()
        .map(|record| match record.as_value().get("title") {
            Some(QueryValue::Str(title)) => title.to_string(),
            other => panic!("row without a title: {other:?}"),
        })
        .collect()
}

fn index_used(result: &QueryResult) -> Option<&str> {
    result.stats.as_ref().unwrap().index_used.as_deref()
}

fn words(scope: &dyn FieldResolver, query: &str) -> Filter {
    qf::fts(scope, "about", query, "and").unwrap()
}

fn lang(scope: &dyn FieldResolver, value: &str) -> Filter {
    qf::eq(scope, "lang", value).unwrap()
}

/// Red before the fix: the scan looks for the literal word "captains".
#[tokio::test]
async fn words_match_by_the_index_next_to_another_condition() {
    let table = table(BOOKS).await;
    text_index(&table, "by_about", "about").await;
    let s = scope(&table).await;
    let shapes = [
        qf::and([words(&*s, "captains"), lang(&*s, "en")]),
        qf::and([lang(&*s, "en"), words(&*s, "captains")]),
        qf::and([qf::and([words(&*s, "captains")]), lang(&*s, "en")]),
    ];
    for filter in shapes {
        let result = run(&table, Query::from("books"), filter).await;
        assert_eq!(titles(&result), ["twice", "once"], "best match first");
        assert_eq!(index_used(&result), Some("index2_ranked"));
        assert_eq!(result.stats.unwrap().records_scanned, 3);
    }
}

#[tokio::test]
async fn a_page_and_its_total_count_only_rows_that_pass() {
    let table = table(BOOKS).await;
    text_index(&table, "by_about", "about").await;
    let s = scope(&table).await;
    let filter = qf::and([words(&*s, "captains"), lang(&*s, "en")]);
    let result = run(
        &table,
        Query::from("books").limit(1).count_total(true),
        filter,
    )
    .await;
    assert_eq!(titles(&result), ["twice"]);
    let page = result.pagination.expect("a page was asked for");
    assert_eq!(page.total_count, Some(2));
}

#[tokio::test]
async fn two_text_conditions_must_both_match() {
    let table = table(BOOKS).await;
    text_index(&table, "by_about", "about").await;
    let s = scope(&table).await;
    let filter = qf::and([words(&*s, "captains"), words(&*s, "tales")]);
    let result = run(&table, Query::from("books"), filter).await;
    assert_eq!(titles(&result), ["once"]);
}

#[tokio::test]
async fn a_cap_counts_rows_of_the_answer() {
    let table = table(BOOKS).await;
    text_index(&table, "by_about", "about").await;
    let s = scope(&table).await;
    let mut capped = words(&*s, "captains");
    if let Filter::Fts { limit, .. } = &mut capped {
        *limit = Some(1);
    }
    // The best match of all is in the other language and must not use the cap.
    let result = run(
        &table,
        Query::from("books"),
        qf::and([capped, lang(&*s, "en")]),
    )
    .await;
    assert_eq!(titles(&result), ["twice"]);
}

#[tokio::test]
async fn nothing_matching_is_an_empty_answer_of_the_index() {
    let table = table(BOOKS).await;
    text_index(&table, "by_about", "about").await;
    let s = scope(&table).await;
    let filter = qf::and([words(&*s, "schooners"), lang(&*s, "en")]);
    let result = run(&table, Query::from("books"), filter).await;
    assert!(result.records.is_empty());
    assert_eq!(index_used(&result), Some("index2_ranked"));
}

#[tokio::test]
async fn without_a_text_index_and_under_or_the_table_is_scanned() {
    let table = table(BOOKS).await;
    let s = scope(&table).await;
    let filter = qf::and([words(&*s, "captain"), lang(&*s, "en")]);
    let result = run(&table, Query::from("books"), filter).await;
    assert_eq!(result.records.len(), 2);
    assert_eq!(index_used(&result), None);

    text_index(&table, "by_about", "about").await;
    let filter = qf::or([words(&*s, "captain"), lang(&*s, "en")]);
    let result = run(&table, Query::from("books"), filter).await;
    assert_eq!(result.records.len(), 4);
    assert_eq!(index_used(&result), None);
}

#[tokio::test]
async fn explain_names_the_index_only_when_there_is_one() {
    let table = table(BOOKS).await;
    let s = scope(&table).await;
    let filter = qf::and([words(&*s, "captains"), lang(&*s, "en")]);
    let plan = run(&table, Query::from("books").explain(), filter.clone()).await;
    assert_ne!(plan.explain.unwrap().plan_type, PlanType::Index2);
    text_index(&table, "by_about", "about").await;
    let plan = run(&table, Query::from("books").explain(), filter).await;
    assert_eq!(plan.explain.unwrap().plan_type, PlanType::Index2);
}

/// Many text matches: a regular index on the other field narrows them before
/// the rows are loaded, and the answer stays the same.
#[tokio::test]
async fn a_regular_index_narrows_many_matches() {
    let names: Vec<String> = (0..300).map(|i| format!("t{i}")).collect();
    let rows: Vec<(&str, &str, &str)> = names
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let lang = if i % 100 == 0 { "ru" } else { "en" };
            (name.as_str(), "a captain", lang)
        })
        .collect();
    let table = table(&rows).await;
    text_index(&table, "by_about", "about").await;
    let s = scope(&table).await;
    let filter = qf::and([words(&*s, "captains"), lang(&*s, "ru")]);
    let scanned = |result: &QueryResult| result.stats.as_ref().unwrap().records_scanned;

    let before = run(&table, Query::from("books"), filter.clone()).await;
    assert_eq!(scanned(&before), 300);
    table.create_index("by_lang", &["lang"]).await.unwrap();
    let after = run(&table, Query::from("books"), filter).await;
    assert_eq!(scanned(&after), 3);
    assert_eq!(titles(&after), titles(&before));
    assert_eq!(after.records.len(), 3);
}
