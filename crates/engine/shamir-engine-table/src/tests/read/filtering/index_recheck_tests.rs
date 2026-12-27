//! A row read through an index is checked against what the query asked: its
//! entry may be behind the row. The tests write rows past the indexes.

use std::sync::Arc;

use shamir_engine_query::query::filter::eval_context::FilterContext;
use shamir_query_builder::write::field_dictionary::LocalFieldDictionary;
use shamir_query_builder::{ddl, filter as qf};
use shamir_query_types::admin::types::CreateIndexOp;
use shamir_query_types::batch::BatchOp;
use shamir_query_types::filter::{Filter, FilterValue};
use shamir_query_types::read::select::Select;
use shamir_query_types::read::{
    AggFunc, AggregateField, FieldId, IdPath, OutputSlot, QueryRecord, QueryResult, ReadQuery,
    SelectItem,
};
use shamir_query_types::write::DVal;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::{RecordKey, Store};
use shamir_tx::{IsolationLevel, MvccStore, RepoTxGate, TxContext, TxId};
use shamir_types::core::interner::Interner;
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;
use shamir_types::types::value::QueryValue;

use crate::support::test_seams::test_support::filter_field_target::{field_target, id_path};
use crate::TableManager;

struct Fixture {
    table: TableManager,
    mvcc: Arc<MvccStore>,
    gate: Arc<RepoTxGate>,
    data: Arc<dyn Store>,
    info: Arc<dyn Store>,
    history: Arc<dyn Store>,
}

async fn fixture() -> Fixture {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let history: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let gate = Arc::new(RepoTxGate::fresh());
    let mvcc = Arc::new(MvccStore::new(Arc::clone(&history), Arc::clone(&gate)));
    let table = TableManager::create("t".into(), Arc::clone(&data), Arc::clone(&info))
        .await
        .unwrap()
        .with_mvcc_store(Arc::clone(&mvcc));
    let interner = table.interner().get().await.unwrap();
    interner.touch_ind("score").unwrap();
    interner.touch_ind("name").unwrap();
    table.interner().persist().await.unwrap();
    Fixture {
        table,
        mvcc,
        gate,
        data,
        info,
        history,
    }
}

async fn row(table: &TableManager, score: i64, name: &str) -> InnerValue {
    let interner = table.interner().get().await.unwrap();
    let mut map = new_map();
    map.insert(
        interner.touch_ind("score").unwrap().into_key(),
        InnerValue::Int(score),
    );
    map.insert(
        interner.touch_ind("name").unwrap().into_key(),
        InnerValue::Str(name.to_owned()),
    );
    InnerValue::Map(map)
}

/// Replace a row without telling the indexes.
async fn overwrite(fx: &Fixture, id: RecordId, score: i64, name: &str) {
    let bytes = row(&fx.table, score, name).await.to_bytes().unwrap();
    fx.mvcc
        .set_versioned(RecordKey::from_slice(id.as_bytes()), bytes)
        .await
        .unwrap();
}

async fn read(table: &TableManager, query: &ReadQuery, tx: Option<&TxContext>) -> QueryResult {
    let interner = table.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);
    table.read_tx(query, &ctx, tx).await.unwrap()
}

async fn extreme(table: &TableManager, func: AggFunc) -> QueryResult {
    let interner = table.interner().get().await.unwrap();
    let mut query = ReadQuery::new("t");
    query.select = Select {
        items: vec![SelectItem::Aggregate {
            func,
            field: AggregateField::Field(id_path(interner, "score")),
            input: None,
            alias: OutputSlot(0),
            distinct: false,
        }],
        distinct: false,
    };
    read(table, &query, None).await
}

#[tokio::test]
async fn min_skips_an_entry_the_row_no_longer_backs() {
    let fx = fixture().await;
    fx.table
        .create_sorted_index("score_idx", &["score"])
        .await
        .unwrap();
    let low = fx
        .table
        .insert(&row(&fx.table, 1, "a").await)
        .await
        .unwrap();
    for score in [2, 3] {
        fx.table
            .insert(&row(&fx.table, score, "b").await)
            .await
            .unwrap();
    }
    // The entry says 1, the row says 5: a scan answers 2 and 5.
    overwrite(&fx, low, 5, "a").await;
    let min = extreme(&fx.table, AggFunc::Min).await;
    assert!(!min
        .stats
        .unwrap()
        .index_used
        .unwrap_or_default()
        .contains("_min"));
    // The entry outlives the row.
    fx.mvcc
        .delete_versioned(RecordKey::from_slice(low.as_bytes()))
        .await
        .unwrap();
    let min = extreme(&fx.table, AggFunc::Min).await;
    assert_eq!(min.records.len(), 1);
    assert!(!min
        .stats
        .unwrap()
        .index_used
        .unwrap_or_default()
        .contains("_min"));
}

#[tokio::test]
async fn a_covering_entry_of_an_unknown_version_is_compared_with_the_row() {
    let fx = fixture().await;
    fx.table
        .create_sorted_index_with_include("score_idx", &["score"], vec![vec!["name".to_string()]])
        .await
        .unwrap();
    let id = fx
        .table
        .insert(&row(&fx.table, 30, "old").await)
        .await
        .unwrap();
    overwrite(&fx, id, 90, "new").await;
    // As after a restart: the same stores, no versions in memory.
    let mvcc = Arc::new(MvccStore::new(
        Arc::clone(&fx.history),
        Arc::clone(&fx.gate),
    ));
    let reopened = TableManager::create("t".into(), Arc::clone(&fx.data), Arc::clone(&fx.info))
        .await
        .unwrap()
        .with_mvcc_store(mvcc);
    let interner = reopened.interner().get().await.unwrap();
    let query = ReadQuery::new("t")
        .select(Select::fields([field_target(interner, "name")]))
        .filter(Filter::Between {
            field: field_target(interner, "score"),
            from: FilterValue::Int(20),
            to: FilterValue::Int(40),
        });
    let result = read(&reopened, &query, None).await;
    assert!(result.records.is_empty(), "{:?}", result.records);
}

async fn with_lower_index(fx: &Fixture) -> ReadQuery {
    let interner = fx.table.interner().get().await.unwrap();
    let name = interner.touch_ind("name").unwrap().into_key().id();
    let op = CreateIndexOp {
        create_index: "name_lower".into(),
        table: "t".into(),
        fields: vec![IdPath::new(vec![FieldId::new(name).unwrap()]).unwrap()],
        unique: false,
        sorted: false,
        repo: "main".into(),
        index_type: Some("functional".into()),
        fts_tokenizer: None,
        fts_language: None,
        functional_op: Some("lower".into()),
        functional_args: None,
        vector_dim: None,
        vector_metric: None,
        vector_quantization: None,
        include: Vec::new(),
        if_not_exists: false,
    };
    fx.table.create_index_v2(&op).await.unwrap();
    ReadQuery::new("t").filter(Filter::Computed {
        expr_op: "lower".into(),
        field: field_target(interner, "name"),
        expr_args: None,
        cmp: "eq".into(),
        value: FilterValue::String("alice".into()),
    })
}

#[tokio::test]
async fn a_functional_lookup_checks_the_row_it_read() {
    let fx = fixture().await;
    let query = with_lower_index(&fx).await;
    let id = fx
        .table
        .insert(&row(&fx.table, 1, "Alice").await)
        .await
        .unwrap();
    assert_eq!(read(&fx.table, &query, None).await.records.len(), 1);
    overwrite(&fx, id, 1, "Bob").await;
    let result = read(&fx.table, &query, None).await;
    assert!(result.records.is_empty(), "{:?}", result.records);
}

#[tokio::test]
async fn a_pessimistic_functional_search_sees_its_own_insert() {
    let fx = fixture().await;
    let query = with_lower_index(&fx).await;
    let mut tx = TxContext::new(TxId::new(1), 0, u64::MAX, IsolationLevel::Pessimistic);
    let value = row(&fx.table, 1, "Alice").await;
    fx.table.insert_tx(&value, Some(&mut tx)).await.unwrap();
    let result = read(&fx.table, &query, Some(&tx)).await;
    assert_eq!(result.records.len(), 1);
}

// ─── #2604: a pessimistic transaction answers like a snapshot one ────────────
//
// After an insert, an update and a delete of the transaction, bare and
// filtered functional and full-text searches answer from rows, and both
// isolation levels agree with independently counted identities.

async fn text_row(table: &TableManager, score: i64, name: &str, about: &str) -> InnerValue {
    let interner = table.interner().get().await.unwrap();
    let mut map = new_map();
    map.insert(
        interner.touch_ind("score").unwrap().into_key(),
        InnerValue::Int(score),
    );
    map.insert(
        interner.touch_ind("name").unwrap().into_key(),
        InnerValue::Str(name.to_owned()),
    );
    map.insert(
        interner.touch_ind("about").unwrap().into_key(),
        InnerValue::Str(about.to_owned()),
    );
    InnerValue::Map(map)
}

async fn fts_scope(table: &TableManager) -> std::rc::Rc<LocalFieldDictionary> {
    let interner = table.interner().get().await.unwrap();
    let id = interner.touch_ind("about").unwrap().into_key().id();
    let pairs = vec![("about", FieldId::new(id).unwrap())];
    std::rc::Rc::new(LocalFieldDictionary::from_pairs(pairs).unwrap())
}

async fn with_fts_index(fx: &Fixture, scope: &std::rc::Rc<LocalFieldDictionary>) {
    let BatchOp::CreateIndex(op) = ddl::create_index("by_about", "t")
        .field("about")
        .index_type("fts")
        .fts_tokenizer("stemmed_en")
        .build(&**scope)
        .unwrap()
    else {
        panic!("expected CREATE INDEX")
    };
    fx.table.create_index_v2(&op).await.unwrap();
}

fn lower_of(interner: &Interner, name: &str) -> Filter {
    Filter::Computed {
        expr_op: "lower".into(),
        field: field_target(interner, "name"),
        expr_args: None,
        cmp: "eq".into(),
        value: FilterValue::String(name.into()),
    }
}

fn fts_of(scope: &std::rc::Rc<LocalFieldDictionary>, term: &str) -> Filter {
    qf::fts(&**scope, "about", term, "and").unwrap()
}

fn eq_score(interner: &Interner, score: i64) -> Filter {
    Filter::Eq {
        field: field_target(interner, "score"),
        value: FilterValue::Int(score),
    }
}

fn and(filters: Vec<Filter>) -> Filter {
    Filter::And { filters }
}

/// The sorted `score` projection each query must answer, counted from the
/// data by hand, for every operation of the transaction. The committed
/// neighbour Alice (score 9) says "captain" like the transaction's Alice
/// but its score must keep it out of every filtered answer.
fn expected_of(op: Op) -> Vec<(&'static str, Vec<i64>)> {
    let alice: Vec<i64> = match op {
        // The transaction's Alice (1) and the committed Alice (9).
        Op::Insert => vec![1, 9],
        Op::Update | Op::Delete => vec![9],
    };
    let alice_1: Vec<i64> = match op {
        Op::Insert => vec![1],
        Op::Update | Op::Delete => Vec::new(),
    };
    let carol: Vec<i64> = match op {
        Op::Update => vec![3],
        Op::Insert | Op::Delete => Vec::new(),
    };
    let captain: Vec<i64> = match op {
        Op::Insert => vec![1, 9],
        Op::Update | Op::Delete => vec![9],
    };
    let captain_1: Vec<i64> = match op {
        Op::Insert => vec![1],
        Op::Update | Op::Delete => Vec::new(),
    };
    let alone: Vec<i64> = match op {
        // The committed Bob (2); the updated Carol (3) joins on update.
        Op::Update => vec![2, 3],
        Op::Insert | Op::Delete => vec![2],
    };
    let alone_3: Vec<i64> = match op {
        Op::Update => vec![3],
        Op::Insert | Op::Delete => Vec::new(),
    };
    vec![
        ("alice lower bare", alice),
        ("alice lower filtered", alice_1),
        ("carol lower bare", carol.clone()),
        ("carol lower filtered", carol),
        ("captain bare", captain),
        ("captain filtered", captain_1),
        ("alone bare", alone),
        ("alone filtered", alone_3),
    ]
}

/// The sorted scores of the read, over both row shapes a field projection
/// produces: the slot-keyed `Projection` of the numeric contract and the
/// name-keyed `Direct` map row of the legacy one, which carries the score
/// under its field name. Anything else is a failure, not a silent skip.
fn scores_of(result: &QueryResult) -> Vec<i64> {
    let mut scores = Vec::new();
    for record in &result.records {
        match record {
            QueryRecord::Projection(values, _) => match values.get(&OutputSlot(0)) {
                Some(DVal::Int(score)) => scores.push(*score),
                other => panic!("expected strict Int at OutputSlot(0), got {other:?}"),
            },
            QueryRecord::Direct(qv) => match &qv["score"] {
                QueryValue::Int(score) => scores.push(*score),
                other => panic!("expected strict Int at \"score\", got {other:?}"),
            },
            other => panic!("Projection or Direct row expected, got {other:?}"),
        }
    }
    scores.sort_unstable();
    scores
}

#[derive(Clone, Copy)]
enum Op {
    Insert,
    Update,
    Delete,
}

async fn parity_of_op(op: Op, isolation: IsolationLevel) {
    let fx = fixture().await;
    with_lower_index(&fx).await;
    let scope = fts_scope(&fx.table).await;
    with_fts_index(&fx, &scope).await;
    // The committed neighbours are seeded before the transaction, so both
    // isolation levels must see them: Alice (9) matches the transaction's
    // Alice's text with a score only the residual filters out, Bob answers
    // the "alone" reads.
    fx.table
        .insert(&text_row(&fx.table, 9, "Alice", "a captain and a tale").await)
        .await
        .unwrap();
    fx.table
        .insert(&text_row(&fx.table, 2, "Bob", "two years alone").await)
        .await
        .unwrap();
    let interner = fx.table.interner().get().await.unwrap();
    let mut tx = TxContext::new(TxId::new(1), 0, u64::MAX, isolation);
    let alice_captain = text_row(&fx.table, 1, "Alice", "a captain and a tale").await;
    let carol_alone = text_row(&fx.table, 3, "Carol", "two years alone").await;
    match op {
        Op::Insert => {
            fx.table
                .insert_tx(&alice_captain, Some(&mut tx))
                .await
                .unwrap();
        }
        Op::Update => {
            let id = fx.table.insert(&alice_captain).await.unwrap();
            fx.table
                .update_tx(id, &carol_alone, Some(&mut tx))
                .await
                .unwrap();
        }
        Op::Delete => {
            let id = fx.table.insert(&alice_captain).await.unwrap();
            fx.table.delete_tx(id, Some(&mut tx)).await.unwrap();
        }
    }
    let score = Select::fields([field_target(interner, "score")]);
    let queries: Vec<(&str, ReadQuery)> = vec![
        (
            "alice lower bare",
            ReadQuery::new("t")
                .select(score.clone())
                .filter(lower_of(interner, "alice")),
        ),
        (
            "alice lower filtered",
            ReadQuery::new("t").select(score.clone()).filter(and(vec![
                lower_of(interner, "alice"),
                eq_score(interner, 1),
            ])),
        ),
        (
            "carol lower bare",
            ReadQuery::new("t")
                .select(score.clone())
                .filter(lower_of(interner, "carol")),
        ),
        (
            "carol lower filtered",
            ReadQuery::new("t").select(score.clone()).filter(and(vec![
                lower_of(interner, "carol"),
                eq_score(interner, 3),
            ])),
        ),
        (
            "captain bare",
            ReadQuery::new("t")
                .select(score.clone())
                .filter(fts_of(&scope, "captain")),
        ),
        (
            "captain filtered",
            ReadQuery::new("t")
                .select(score.clone())
                .filter(and(vec![fts_of(&scope, "captain"), eq_score(interner, 1)])),
        ),
        (
            "alone bare",
            ReadQuery::new("t")
                .select(score.clone())
                .filter(fts_of(&scope, "alone")),
        ),
        (
            "alone filtered",
            ReadQuery::new("t")
                .select(score.clone())
                .filter(and(vec![fts_of(&scope, "alone"), eq_score(interner, 3)])),
        ),
    ];
    for ((name, query), (expected_name, expected)) in queries.iter().zip(expected_of(op)) {
        assert_eq!(*name, expected_name, "matrix rows out of order");
        let result = read(&fx.table, query, Some(&tx)).await;
        assert_eq!(
            scores_of(&result),
            expected,
            "{isolation:?} {name}: {:?}",
            result.records
        );
    }
}

#[tokio::test]
async fn a_pessimistic_insert_matches_the_snapshot_answer_functional_and_text() {
    for isolation in [IsolationLevel::Pessimistic, IsolationLevel::Snapshot] {
        parity_of_op(Op::Insert, isolation).await;
    }
}

#[tokio::test]
async fn a_pessimistic_update_matches_the_snapshot_answer_functional_and_text() {
    for isolation in [IsolationLevel::Pessimistic, IsolationLevel::Snapshot] {
        parity_of_op(Op::Update, isolation).await;
    }
}

#[tokio::test]
async fn a_pessimistic_delete_matches_the_snapshot_answer_functional_and_text() {
    for isolation in [IsolationLevel::Pessimistic, IsolationLevel::Snapshot] {
        parity_of_op(Op::Delete, isolation).await;
    }
}
