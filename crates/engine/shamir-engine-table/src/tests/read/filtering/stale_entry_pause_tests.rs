//! Readers that take rows from a name the index gives them: a covering read
//! after a reopen, `count` through an equality index, a functional index and
//! full-text search. The pause between the entry lookup and the row read is
//! modelled deterministically: the row is rewritten or removed behind the
//! index's back, no sleeps.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use shamir_engine_query::query::filter::eval_context::FilterContext;
use shamir_engine_query::query::filter::read_budget::ReadByteMeter;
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
use shamir_storage::error::DbError;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::{RecordKey, Store};
use shamir_tx::{MvccStore, RepoTxGate};
use shamir_types::core::interner::Interner;
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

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
    for name in ["score", "name", "about"] {
        interner.touch_ind(name).unwrap();
    }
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

async fn row(table: &TableManager, score: i64, name: &str, about: &str) -> InnerValue {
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

/// Replace a row without telling the indexes: their entries keep the old
/// values while the row already holds the new ones.
async fn overwrite(fx: &Fixture, id: RecordId, score: i64, name: &str, about: &str) {
    let bytes = row(&fx.table, score, name, about).await.to_bytes().unwrap();
    fx.mvcc
        .set_versioned(RecordKey::from_slice(id.as_bytes()), bytes)
        .await
        .unwrap();
}

/// Remove a row without telling the indexes: their entries outlive the row.
async fn remove(fx: &Fixture, id: RecordId) {
    fx.mvcc
        .delete_versioned(RecordKey::from_slice(id.as_bytes()))
        .await
        .unwrap();
}

async fn read(table: &TableManager, query: &ReadQuery) -> QueryResult {
    let interner = table.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);
    table.read(query, &ctx).await.unwrap()
}

fn label(result: &QueryResult) -> String {
    result
        .stats
        .as_ref()
        .and_then(|stats| stats.index_used.clone())
        .unwrap_or_default()
}

/// `SELECT name WHERE score BETWEEN 20 AND 40` over the covering index.
fn covering(interner: &Interner) -> ReadQuery {
    ReadQuery::new("t")
        .select(Select::fields([field_target(interner, "name")]))
        .filter(Filter::Between {
            field: field_target(interner, "score"),
            from: FilterValue::Int(20),
            to: FilterValue::Int(40),
        })
}

/// A covering read after a real reopen: the versions are gone from memory,
/// so an entry without a version is not trusted — the row it names is read
/// and compared with the condition.
#[tokio::test]
async fn a_covering_read_after_a_reopen_compares_the_row_with_the_condition() {
    let fx = fixture().await;
    fx.table
        .create_sorted_index_with_include("score_idx", &["score"], vec![vec!["name".to_string()]])
        .await
        .unwrap();
    let stale = fx
        .table
        .insert(&row(&fx.table, 30, "b", "b").await)
        .await
        .unwrap();
    fx.table
        .insert(&row(&fx.table, 20, "a", "a").await)
        .await
        .unwrap();
    let interner = fx.table.interner().get().await.unwrap();
    assert_eq!(read(&fx.table, &covering(interner)).await.records.len(), 2);
    // The entry still names the row by 30; the row says 90.
    overwrite(&fx, stale, 90, "b", "b").await;
    // The same stores again, a fresh engine: as after a restart.
    let mvcc = Arc::new(MvccStore::new(
        Arc::clone(&fx.history),
        Arc::clone(&fx.gate),
    ));
    let reopened = TableManager::create("t".into(), Arc::clone(&fx.data), Arc::clone(&fx.info))
        .await
        .unwrap()
        .with_mvcc_store(mvcc);
    let interner = reopened.interner().get().await.unwrap();
    let result = read(&reopened, &covering(interner)).await;
    assert_eq!(result.records.len(), 1, "{:?}", result.records);
    assert!(
        label(&result).contains("covering"),
        "covering path taken: {}",
        label(&result)
    );
}

/// `SELECT count(*) WHERE score = value` over the equality index.
async fn count_eq(table: &TableManager, value: i64) -> QueryResult {
    let interner = table.interner().get().await.unwrap();
    let mut query = ReadQuery::new("t");
    query.select = Select {
        items: vec![SelectItem::CountAll {
            alias: OutputSlot(0),
        }],
        distinct: false,
    };
    query.r#where = Some(Filter::Eq {
        field: field_target(interner, "score"),
        value: FilterValue::Int(value),
    });
    read(table, &query).await
}

/// The count fast path counts the entries of an equality index. A delete
/// in the pause window, behind the index's back, leaves a stale entry: the
/// row it names is gone, and the count must not count it. The recheck reads
/// the rows, so a zero answer stays zero and the index stats stay.
#[tokio::test]
async fn a_count_does_not_count_a_row_deleted_between_the_lookups() {
    let fx = fixture().await;
    fx.table.create_index("by_score", &["score"]).await.unwrap();
    let gone = fx
        .table
        .insert(&row(&fx.table, 30, "a", "a").await)
        .await
        .unwrap();
    let kept = fx
        .table
        .insert(&row(&fx.table, 30, "b", "b").await)
        .await
        .unwrap();
    let moved = fx
        .table
        .insert(&row(&fx.table, 20, "c", "c").await)
        .await
        .unwrap();
    let counted = count_eq(&fx.table, 30).await;
    assert_eq!(value_of(&counted), 2);
    assert!(
        label(&counted).starts_with("idx_"),
        "count through the index: {}",
        label(&counted)
    );
    // A delete between two lookups, behind the index's back: the entry
    // outlives the row and names it still.
    remove(&fx, gone).await;
    let counted = count_eq(&fx.table, 30).await;
    assert_eq!(value_of(&counted), 1);
    assert!(
        label(&counted).starts_with("idx_"),
        "count still through the index: {}",
        label(&counted)
    );
    // The edge at the limit: the last row of a value goes, the entry
    // stays, and the count is zero — through the index, not a scan.
    remove(&fx, kept).await;
    let counted = count_eq(&fx.table, 30).await;
    assert_eq!(value_of(&counted), 0);
    assert!(
        label(&counted).starts_with("idx_"),
        "zero through the index: {}",
        label(&counted)
    );
    // The neighbour: the untouched value counts as before.
    let other = count_eq(&fx.table, 20).await;
    assert_eq!(value_of(&other), 1);
    // A row that changed its value behind the index's back leaves the old
    // entry and answers neither the old value nor an absent one.
    overwrite(&fx, moved, 40, "c", "c").await;
    let other = count_eq(&fx.table, 20).await;
    assert_eq!(value_of(&other), 0);
    let nothing = count_eq(&fx.table, 50).await;
    assert_eq!(value_of(&nothing), 0);
}

/// The count's recheck itself, called directly: the posting is captured
/// before the pause, the row it names is removed behind the index's back
/// during the pause, and the live count answers after it.
#[tokio::test]
async fn count_live_skips_a_posting_whose_row_is_gone() {
    let fx = fixture().await;
    fx.table.create_index("by_score", &["score"]).await.unwrap();
    let gone = fx
        .table
        .insert(&row(&fx.table, 30, "a", "a").await)
        .await
        .unwrap();
    fx.table
        .insert(&row(&fx.table, 30, "b", "b").await)
        .await
        .unwrap();
    let interner = fx.table.interner().get().await.unwrap();
    let score = interner.get_ind("score").unwrap().id();
    let index = fx
        .table
        .plan_equality_index(&[score])
        .expect("the hash index is planned");
    let posting = fx
        .table
        .lookup_equal(index, &[InnerValue::Int(30)])
        .await
        .unwrap()
        .expect("the index is ready");
    assert_eq!(posting.len(), 2);
    // The pause: the row goes, the entry stays.
    remove(&fx, gone).await;
    let filter = Filter::Eq {
        field: field_target(interner, "score"),
        value: FilterValue::Int(30),
    };
    let check = fx.table.compile_row_filter(&filter).await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);
    let (live, examined, corrupt) = fx
        .table
        .count_live(&posting, Some(&check), &ctx)
        .await
        .unwrap();
    assert_eq!(live, 1);
    // The one live row is the only row examined; the gone one is absent.
    assert_eq!(examined, 1);
    assert!(corrupt.is_empty());
}

/// Rows examined by a read, counted at `viewed` like the write budget does.
struct Viewed(AtomicU64);

impl ReadByteMeter for Viewed {
    fn charge(&self, _bytes: u64) -> Result<(), DbError> {
        Ok(())
    }
    fn charge_record(&self, _record: &QueryRecord) -> Result<(), DbError> {
        Ok(())
    }
    fn credit_survivors(&self, _records: &[QueryRecord]) {}
    fn viewed(&self, rows: u64) {
        self.0.fetch_add(rows, Ordering::Relaxed);
    }
}

/// `count(*) WHERE score = value` with a row meter on the context.
async fn count_eq_metered(table: &TableManager, value: i64) -> (QueryResult, u64) {
    let interner = table.interner().get().await.unwrap();
    let mut query = ReadQuery::new("t");
    query.select = Select {
        items: vec![SelectItem::CountAll {
            alias: OutputSlot(0),
        }],
        distinct: false,
    };
    query.r#where = Some(Filter::Eq {
        field: field_target(interner, "score"),
        value: FilterValue::Int(value),
    });
    let meter = Viewed(AtomicU64::new(0));
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs).with_row_byte_meter(Some(&meter));
    let result = table.read(&query, &ctx).await.unwrap();
    (result, meter.0.load(Ordering::Relaxed))
}

/// The indexed count reads and rechecks every posting row, so the row meter
/// must see the rows actually examined — a stale nonmatching candidate is
/// examined too, and an absent value examines nothing (was a hardcoded zero
/// before; now the zero comes from the rows).
#[tokio::test]
async fn an_indexed_count_meters_the_rows_it_actually_examines() {
    let fx = fixture().await;
    fx.table.create_index("by_score", &["score"]).await.unwrap();
    let stale = fx
        .table
        .insert(&row(&fx.table, 30, "a", "a").await)
        .await
        .unwrap();
    fx.table
        .insert(&row(&fx.table, 30, "b", "b").await)
        .await
        .unwrap();
    // Matching: both postings are read and examined.
    let (counted, viewed) = count_eq_metered(&fx.table, 30).await;
    assert_eq!(value_of(&counted), 2);
    assert!(label(&counted).starts_with("idx_"), "{}", label(&counted));
    assert_eq!(viewed, 2);
    // The pause: the row moves to 40 behind the index's back. The stale
    // candidate is still examined — and still not counted.
    overwrite(&fx, stale, 40, "a", "a").await;
    let (counted, viewed) = count_eq_metered(&fx.table, 30).await;
    assert_eq!(value_of(&counted), 1);
    assert!(label(&counted).starts_with("idx_"), "{}", label(&counted));
    assert_eq!(viewed, 2);
    // An absent value has no postings: zero examined, zero counted.
    let (nothing, viewed) = count_eq_metered(&fx.table, 50).await;
    assert_eq!(value_of(&nothing), 0);
    assert_eq!(viewed, 0);
}

/// A posting whose row no longer decodes is corrupt, not a match: the indexed
/// count skips it and reports it in `corrupt_records` like any read path.
#[tokio::test]
async fn an_indexed_count_reports_a_posting_whose_row_is_corrupt() {
    let fx = fixture().await;
    fx.table.create_index("by_score", &["score"]).await.unwrap();
    let bad = fx
        .table
        .insert(&row(&fx.table, 30, "a", "a").await)
        .await
        .unwrap();
    fx.table
        .insert(&row(&fx.table, 30, "b", "b").await)
        .await
        .unwrap();
    // The pause: the row's bytes rot behind the index's back (0xc4 is a
    // bare msgpack header no value lens accepts — see
    // `corrupt_record_byte_path_tests.rs`).
    fx.mvcc
        .set_versioned(
            RecordKey::from_slice(bad.as_bytes()),
            bytes::Bytes::from_static(b"\xc4"),
        )
        .await
        .unwrap();
    let counted = count_eq(&fx.table, 30).await;
    assert_eq!(value_of(&counted), 1);
    assert!(
        label(&counted).starts_with("idx_"),
        "count still through the index: {}",
        label(&counted)
    );
    let corrupt = &counted.corrupt_records;
    assert_eq!(corrupt.len(), 1, "{corrupt:?}");
    assert_eq!(corrupt[0].table, "t");
    assert_eq!(corrupt[0].id, bad);
    // The neighbouring value is untouched: counted, no corrupt report.
    fx.table
        .insert(&row(&fx.table, 20, "c", "c").await)
        .await
        .unwrap();
    let counted = count_eq(&fx.table, 20).await;
    assert_eq!(value_of(&counted), 1);
    assert_eq!(counted.corrupt_records.len(), 0);
}

async fn lower_index(fx: &Fixture) {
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
}

/// A functional lookup between whose steps the row changed its text must not
/// answer with the row the old entry named.
#[tokio::test]
async fn a_functional_hit_is_checked_against_the_row() {
    let fx = fixture().await;
    lower_index(&fx).await;
    let id = fx
        .table
        .insert(&row(&fx.table, 1, "Alice", "a").await)
        .await
        .unwrap();
    let interner = fx.table.interner().get().await.unwrap();
    let query = ReadQuery::new("t").filter(Filter::Computed {
        expr_op: "lower".into(),
        field: field_target(interner, "name"),
        expr_args: None,
        cmp: "eq".into(),
        value: FilterValue::String("alice".into()),
    });
    assert_eq!(read(&fx.table, &query).await.records.len(), 1);
    overwrite(&fx, id, 1, "Bob", "a").await;
    let result = read(&fx.table, &query).await;
    assert!(result.records.is_empty(), "{:?}", result.records);
}

async fn scope_of(table: &TableManager, field: &str) -> std::rc::Rc<LocalFieldDictionary> {
    let interner = table.interner().get().await.unwrap();
    let id = interner.get_ind(field).expect("field interned").id();
    let pairs = vec![(field, FieldId::new(id).expect("nonzero id"))];
    std::rc::Rc::new(LocalFieldDictionary::from_pairs(pairs).unwrap())
}

async fn text_index(table: &TableManager) {
    let scope = scope_of(table, "about").await;
    let BatchOp::CreateIndex(op) = ddl::create_index("by_about", "t")
        .field("about")
        .index_type("fts")
        .fts_tokenizer("stemmed_en")
        .build(&*scope)
        .unwrap()
    else {
        panic!("expected CREATE INDEX")
    };
    table.create_index_v2(&op).await.unwrap();
}

async fn fts_query(table: &TableManager) -> ReadQuery {
    let scope = scope_of(table, "about").await;
    ReadQuery::new("t").filter(qf::fts(&*scope, "about", "captain", "and").unwrap())
}

/// A full-text hit whose row changed its text in the pause window must not
/// come back: the condition is checked on the row that was read.
#[tokio::test]
async fn a_text_hit_is_checked_against_the_row() {
    let fx = fixture().await;
    text_index(&fx.table).await;
    let id = fx
        .table
        .insert(&row(&fx.table, 1, "one", "a captain and a tale").await)
        .await
        .unwrap();
    let query = fts_query(&fx.table).await;
    assert_eq!(read(&fx.table, &query).await.records.len(), 1);
    overwrite(&fx, id, 1, "one", "two years alone").await;
    let result = read(&fx.table, &query).await;
    assert!(result.records.is_empty(), "{:?}", result.records);
    // A deleted row is the same refusal: the stale posting must not resurrect
    // the row.
    remove(&fx, id).await;
    let result = read(&fx.table, &query).await;
    assert!(result.records.is_empty(), "{:?}", result.records);
}

// ─── min/max: sorted index walk, then the read of the named row ──────────────

/// Replace a row without telling the sorted index: the entry keeps the old
/// value while the row already holds the new one.
async fn overwrite_score(fx: &Fixture, id: RecordId, score: i64) {
    let mut map = new_map();
    let interner = fx.table.interner().get().await.unwrap();
    map.insert(interner.get_ind("score").unwrap(), InnerValue::Int(score));
    let bytes = InnerValue::Map(map).to_bytes().unwrap();
    fx.mvcc
        .set_versioned(RecordKey::from_slice(id.as_bytes()), bytes)
        .await
        .unwrap();
}

async fn score_row(table: &TableManager, score: i64) -> InnerValue {
    let interner = table.interner().get().await.unwrap();
    let mut map = new_map();
    map.insert(
        interner.touch_ind("score").unwrap().into_key(),
        InnerValue::Int(score),
    );
    InnerValue::Map(map)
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
    read(table, &query).await
}

fn value_of(result: &QueryResult) -> i64 {
    match result.records.as_slice() {
        [QueryRecord::Projection(values, _)] => match values.get(&OutputSlot(0)) {
            Some(DVal::Int(v)) => *v,
            other => panic!("expected Int at OutputSlot(0), got {other:?}"),
        },
        other => panic!("expected one projection record, got {other:?}"),
    }
}

/// An entry the row still backs is answered by the index walk, for both
/// directions, with the extreme values the rows hold.
#[tokio::test]
async fn an_intact_extreme_is_answered_by_the_sorted_index() {
    let fx = fixture().await;
    fx.table
        .create_sorted_index("score_idx", &["score"])
        .await
        .unwrap();
    for score in [1, 2, 3] {
        fx.table
            .insert(&score_row(&fx.table, score).await)
            .await
            .unwrap();
    }
    let min = extreme(&fx.table, AggFunc::Min).await;
    assert_eq!(value_of(&min), 1);
    assert!(label(&min).contains("_min"), "{}", label(&min));
    let max = extreme(&fx.table, AggFunc::Max).await;
    assert_eq!(value_of(&max), 3);
    assert!(label(&max).contains("_max"), "{}", label(&max));
}

/// The entry says 1, the row says 5: the walk falls through to the scan,
/// which answers 2 both when the row moved and when it is gone.
#[tokio::test]
async fn min_skips_a_row_that_left_its_entry_between_the_lookup_and_the_read() {
    let fx = fixture().await;
    fx.table
        .create_sorted_index("score_idx", &["score"])
        .await
        .unwrap();
    let low = fx
        .table
        .insert(&score_row(&fx.table, 1).await)
        .await
        .unwrap();
    for score in [2, 3] {
        fx.table
            .insert(&score_row(&fx.table, score).await)
            .await
            .unwrap();
    }
    overwrite_score(&fx, low, 5).await;
    let min = extreme(&fx.table, AggFunc::Min).await;
    assert_eq!(value_of(&min), 2);
    // The entry outlives the row: no "row not found", the scan answers 2.
    remove(&fx, low).await;
    let min = extreme(&fx.table, AggFunc::Min).await;
    assert_eq!(value_of(&min), 2);
}

/// The entry says 3, the row says 0: the answer comes from the rows, and is
/// 2 both when the row moved and when it is gone.
#[tokio::test]
async fn max_skips_a_row_that_left_its_entry_between_the_lookup_and_the_read() {
    let fx = fixture().await;
    fx.table
        .create_sorted_index("score_idx", &["score"])
        .await
        .unwrap();
    for score in [1, 2] {
        fx.table
            .insert(&score_row(&fx.table, score).await)
            .await
            .unwrap();
    }
    let high = fx
        .table
        .insert(&score_row(&fx.table, 3).await)
        .await
        .unwrap();
    overwrite_score(&fx, high, 0).await;
    let max = extreme(&fx.table, AggFunc::Max).await;
    assert_eq!(value_of(&max), 2);
    // The entry outlives the row: the scan answers 2, not an error.
    remove(&fx, high).await;
    let max = extreme(&fx.table, AggFunc::Max).await;
    assert_eq!(value_of(&max), 2);
}

#[tokio::test]
async fn an_extreme_of_an_empty_table_is_empty() {
    let fx = fixture().await;
    fx.table
        .create_sorted_index("score_idx", &["score"])
        .await
        .unwrap();
    let min = extreme(&fx.table, AggFunc::Min).await;
    // An ungrouped aggregate answers one row, null over no rows.
    match min.records.as_slice() {
        [QueryRecord::Projection(values, _)] => {
            assert!(
                matches!(values.get(&OutputSlot(0)), Some(DVal::Null)),
                "{values:?}"
            )
        }
        other => panic!("expected one projection record, got {other:?}"),
    }
}
