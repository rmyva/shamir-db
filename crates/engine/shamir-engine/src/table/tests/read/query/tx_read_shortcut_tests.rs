//! B04: independent numeric/text snapshot + overlay oracle; no indexed oracle reads.
//! Before B04 every shortcut below used committed postings/counters and ignored
//! staging. Snapshot scans and vectored fallbacks also used current MVCC state.

use std::rc::Rc;
use std::sync::Arc;

use futures::StreamExt;
use shamir_query_builder::write::field_dictionary::{FieldResolver, LocalFieldDictionary};
use shamir_query_builder::{ddl, filter, select, Query};
use shamir_query_types::batch::BatchOp;
use shamir_query_types::read::{FieldId, FieldTarget, OrderByItem, OutputSlot, ReadQuery};
use shamir_query_types::write::DVal;
use shamir_storage::error::DbError;
use shamir_storage::storage_in_memory::InMemoryRepo;
use shamir_storage::types::RecordKey;
use shamir_tx::predicate_set::PredicateDep;
use shamir_tx::{IsolationLevel, TxContext};
use shamir_types::core::interner::InternerKey;
use shamir_types::record_view::RecordView;
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;
use shamir_types::types::value::QueryValue;

use crate::repo::RepoInstance;
use crate::table::{TableConfig, TableManager};
use crate::tx::CommitError;
use shamir_engine_query::query::filter::FilterContext;
use shamir_engine_query::query::read::{QueryRecord, QueryResult};
use shamir_engine_repo::repo_types::BoxRepo;

fn repo() -> RepoInstance {
    RepoInstance::new(
        "b04".into(),
        BoxRepo::InMemory(Arc::new(InMemoryRepo::new())),
        Vec::new(),
    )
}

async fn row(table: &TableManager, score: i64, body: &str) -> InnerValue {
    let interner = table.interner().get().await.unwrap();
    let mut map = new_map();
    for (name, value) in [
        ("score", InnerValue::Int(score)),
        ("body", InnerValue::Str(body.into())),
        ("tag", InnerValue::Str("yes".into())),
    ] {
        map.insert(interner.touch_ind(name).unwrap().into_key(), value);
    }
    table.interner().persist().await.unwrap();
    InnerValue::Map(map)
}

async fn scope(table: &TableManager) -> Rc<LocalFieldDictionary> {
    let interner = table.interner().get().await.unwrap();
    let mut pairs = Vec::new();
    for name in ["score", "body", "tag"] {
        let id = interner
            .get_ind(name)
            .unwrap_or_else(|| panic!("field {name:?} not interned for test query"))
            .id();
        pairs.push((name, FieldId::new(id).expect("nonzero field id")));
    }
    Rc::new(LocalFieldDictionary::from_pairs(pairs).unwrap())
}

/// Overlay-only scope: every tested spelling is interned through the
/// transaction's interner overlay (never the base interner) and the scope's
/// builder IDs are exactly the overlay IDs.
async fn overlay_scope(
    table: &TableManager,
    tx: &TxContext,
    fields: &[&str],
) -> Rc<LocalFieldDictionary> {
    let base = table.interner().get().await.unwrap();
    let mut pairs = Vec::new();
    for name in fields {
        assert!(
            base.get_ind(name).is_none(),
            "{name:?} must not be published in the base interner"
        );
        let layered = shamir_tx::LayeredInterner::Layered {
            base,
            overlay: &tx.interner_overlay,
            next_overlay_id: &tx.next_overlay_id,
        };
        let id = layered
            .try_touch_sync(name)
            .unwrap_or_else(|error| panic!("{name:?} must intern into the tx overlay: {error:?}"));
        assert!(
            id >= shamir_tx::OVERLAY_ID_BASE,
            "{name:?} must receive an overlay-only id, got {id}"
        );
        pairs.push((*name, FieldId::new(id).expect("nonzero field id")));
    }
    Rc::new(LocalFieldDictionary::from_pairs(pairs).unwrap())
}

/// One-field staged record keyed by the overlay FieldId itself (never the base
/// interner): serialize with `InnerValue::to_bytes()` and stage via the
/// storage-byte batch path so no test field is published in the base interner.
fn staged_overlay_record(field: FieldId, value: i64) -> InnerValue {
    let mut map = new_map();
    map.insert(InternerKey::new(field.get()), InnerValue::Int(value));
    InnerValue::Map(map)
}

async fn stage_overlay_records(
    table: &TableManager,
    tx: &mut TxContext,
    field: FieldId,
    values: &[i64],
) {
    let staged: Vec<bytes::Bytes> = values
        .iter()
        .map(|value| {
            staged_overlay_record(field, *value)
                .to_bytes()
                .expect("serialize staged overlay record")
        })
        .collect();
    table
        .insert_tx_many_bytes(&staged, tx)
        .await
        .expect("stage overlay bytes");
}

async fn fixture(indexed: bool) -> (RepoInstance, TableManager, Vec<(RecordId, i64, bool)>) {
    let repo = repo();
    repo.add_table_for_test(TableConfig::new("t"));
    let table = repo.get_table("t").await.unwrap();
    let mut rows = Vec::new();
    for (score, matches) in [(10, true), (30, false), (50, true)] {
        let body = if matches { "hello world" } else { "goodbye" };
        let value = row(&table, score, body).await;
        rows.push((table.insert(&value).await.unwrap(), score, matches));
    }
    // Repo tables attach MVCC to the repo gate. Direct insert calls
    // set_versioned, whose VersionGuard commits before insert returns.
    let (tx, guard) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    let mvcc = table.mvcc_store_ref().expect("repo fixture must use MVCC");
    for (id, _, _) in &rows {
        assert!(mvcc.version_of(id.as_bytes()) <= tx.snapshot_version);
    }
    let keys: Vec<_> = rows.iter().map(|(id, _, _)| id.to_bytes()).collect();
    let visible = mvcc.get_at_many(&keys, tx.snapshot_version).await.unwrap();
    assert_eq!(visible.len(), rows.len());
    assert!(visible.iter().all(Option::is_some));
    drop(guard);
    if indexed {
        table.create_index("tag_idx", &["tag"]).await.unwrap();
        table
            .create_sorted_index("score_idx", &["score"])
            .await
            .unwrap();
        let scope = scope(&table).await;
        let BatchOp::CreateIndex(op) = ddl::create_index("search", "t")
            .field("body")
            .index_type("fts")
            .build(&*scope)
            .unwrap()
        else {
            panic!("CREATE INDEX expected")
        };
        table.create_index_v2(&op).await.unwrap();
    }
    (repo, table, rows)
}

async fn read(table: &TableManager, query: &ReadQuery, tx: Option<&TxContext>) -> QueryResult {
    let interner = table.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);
    table.read_tx(query, &ctx, tx).await.unwrap()
}

/// Projected scalar from a local read row: slot-keyed `Projection` (wire
/// shape) or the canonical local `Direct` document keyed by the projected
/// field spelling.
fn projected_int(row: &QueryRecord, field: &str) -> i64 {
    match row {
        QueryRecord::Projection(values, _) => match values.get(&OutputSlot(0)) {
            Some(DVal::Int(value)) => *value,
            other => panic!("expected strict Int at OutputSlot(0), got {other:?}"),
        },
        QueryRecord::Direct(qv) => match &qv[field] {
            QueryValue::Int(value) => *value,
            other => panic!("expected strict Int at {field:?}, got {other:?}"),
        },
        // LocalDirect contract rows staged inside the tx (write overlay):
        // name-keyed fields with the record id in the carrier (see
        // read_asof_seek.rs / read_index_scan.rs `RowContract::LocalDirect`).
        QueryRecord::Inserted(rec) => match rec.fields.get(field) {
            Some(QueryValue::Int(value)) => *value,
            other => panic!(
                "expected strict Int at {field:?} in the inserted overlay row, got {other:?}"
            ),
        },
        other => panic!("Projection, Direct or Inserted row expected, got {other:?}"),
    }
}

fn scores(result: &QueryResult) -> Vec<i64> {
    result
        .records
        .iter()
        .map(|r| match r {
            QueryRecord::Projection(values, _) => match values.get(&OutputSlot(0)) {
                Some(DVal::Int(score)) => *score,
                other => panic!("expected strict Int at OutputSlot(0), got {other:?}"),
            },
            QueryRecord::Direct(qv) => match &qv["score"] {
                QueryValue::Int(score) => *score,
                other => panic!("expected strict Int at \"score\", got {other:?}"),
            },
            QueryRecord::Inserted(rec) => match rec.fields.get("score") {
                Some(QueryValue::Int(score)) => *score,
                other => panic!(
                    "expected strict Int at \"score\" in the inserted overlay row, got {other:?}"
                ),
            },
            other => panic!("Projection, Direct or Inserted row expected, got {other:?}"),
        })
        .collect()
}

async fn query(table: &TableManager, class: &str) -> ReadQuery {
    let scope = scope(table).await;
    let q = Query::from("t").with_scope(Rc::clone(&scope) as Rc<dyn FieldResolver>);
    match class {
        "counter" => q.select([select::count_all(0)]).build().unwrap(),
        "min" => q
            .select([select::min(&*scope, "score", 0).unwrap()])
            .build()
            .unwrap(),
        "max" => q
            .select([select::max(&*scope, "score", 0).unwrap()])
            .build()
            .unwrap(),
        "fts" => q
            .select(["score"])
            .where_(filter::fts(&*scope, "body", "hello", "and").unwrap())
            .build()
            .unwrap(),
        "base" => q
            .select(["score"])
            .where_(filter::eq(&*scope, "tag", "yes").unwrap())
            .build()
            .unwrap(),
        "in" => q
            .select(["score"])
            .where_(filter::in_(&*scope, "tag", ["yes", "maybe"]).unwrap())
            .build()
            .unwrap(),
        "range" => q
            .select(["score"])
            .where_(filter::gte(&*scope, "score", 0).unwrap())
            .build()
            .unwrap(),
        "and_range" => q
            .select(["score"])
            .where_(filter::and([
                filter::gte(&*scope, "score", 0).unwrap(),
                filter::contains(&*scope, "body", "o").unwrap(),
            ]))
            .build()
            .unwrap(),
        "order" => q
            .select(["score"])
            .order_by_asc("score")
            .limit(2)
            .build()
            .unwrap(),
        "keyset" => q
            .select(["score"])
            .order_by_asc("score")
            .after(vec![DVal::Int(0)], Some(2))
            .build()
            .unwrap(),
        "scan" => q
            .select(["score"])
            .where_(filter::contains(&*scope, "body", "o").unwrap())
            .build()
            .unwrap(),
        _ => panic!("unknown class"),
    }
}

async fn mutate(
    table: &TableManager,
    tx: &mut TxContext,
    rows: &mut Vec<(RecordId, i64, bool)>,
    mutation: &str,
    maximum: bool,
) {
    let score = if maximum { 60 } else { 5 };
    let value = row(table, score, "hello staged").await;
    let position = if maximum { rows.len() - 1 } else { 0 };
    match mutation {
        "insert" => {
            let id = table.insert_tx(&value, Some(tx)).await.unwrap();
            rows.push((id, score, true));
        }
        "update" => {
            assert!(table
                .update_tx(rows[position].0, &value, Some(tx))
                .await
                .unwrap());
            rows[position].1 = score;
            rows[position].2 = true;
        }
        "delete" => {
            assert!(table.delete_tx(rows[position].0, Some(tx)).await.unwrap());
            rows.remove(position);
        }
        _ => panic!("unknown mutation"),
    }
}

fn assert_oracle(result: &QueryResult, class: &str, rows: &[(RecordId, i64, bool)]) {
    let mut expected: Vec<_> = rows
        .iter()
        .filter(|(_, _, matches)| class != "fts" || *matches)
        .map(|(_, score, _)| *score)
        .collect();
    expected.sort_unstable();
    if matches!(class, "counter" | "min" | "max") {
        let label = match class {
            "counter" => "count",
            "min" => "min_score",
            _ => "max_score",
        };
        let answer = match class {
            "counter" => rows.len() as i64,
            "min" => expected[0],
            _ => *expected.last().unwrap(),
        };
        assert_eq!(result.records.len(), 1);
        match &result.records[0] {
            QueryRecord::Projection(values, _) => assert_eq!(
                values.get(&OutputSlot(0)),
                Some(&DVal::Int(answer)),
                "{label} aggregate at OutputSlot(0)",
            ),
            QueryRecord::Direct(qv) => assert_eq!(
                &qv[label],
                &QueryValue::Int(answer),
                "{label} aggregate keyed by the aggregate label, got {qv:?}",
            ),
            QueryRecord::Inserted(rec) => assert_eq!(
                rec.fields.get(label),
                Some(&QueryValue::Int(answer)),
                "{label} aggregate keyed by the aggregate label in the inserted overlay row, got {:?}",
                rec.fields,
            ),
            other => panic!("Projection, Direct or Inserted row expected, got {other:?}"),
        }
    } else if matches!(class, "order" | "keyset") {
        expected.truncate(2);
        assert_eq!(scores(result), expected, "{class}");
    } else {
        let mut actual = scores(result);
        actual.sort_unstable();
        assert_eq!(actual, expected, "{class}");
    }
}

#[tokio::test]
async fn tx_read_shortcut_overlay_matrix() {
    for isolation in [IsolationLevel::Snapshot, IsolationLevel::Serializable] {
        for class in [
            "counter",
            "min",
            "max",
            "fts",
            "base",
            "range",
            "and_range",
            "order",
            "keyset",
        ] {
            for mutation in ["insert", "update", "delete"] {
                let (repo, table, mut expected) = fixture(true).await;
                let committed = expected.clone();
                let (mut tx, _guard) = repo.begin_tx(isolation).await.unwrap();
                mutate(&table, &mut tx, &mut expected, mutation, class == "max").await;
                let q = query(&table, class).await;
                let actual = read(&table, &q, Some(&tx)).await;
                assert_oracle(&actual, class, &expected);
                // Even COUNT + UPDATE (unchanged cardinality) must bypass the
                // counter; values alone cannot detect that broken dispatch.
                assert!(
                    actual.stats.as_ref().unwrap().index_used.is_none(),
                    "{class}/{mutation}"
                );
                let outside = read(&table, &q, None).await;
                assert_oracle(&outside, class, &committed);
                assert!(
                    outside.stats.as_ref().unwrap().index_used.is_some(),
                    "{class}"
                );
            }
        }
    }
}

#[tokio::test]
async fn tx_read_shortcut_later_commits_and_direct_fallbacks() {
    for isolation in [IsolationLevel::Snapshot, IsolationLevel::Serializable] {
        for mutation in ["insert", "update", "delete"] {
            for staging in [false, true] {
                let (repo, table, snapshot) = fixture(true).await;
                let (mut tx1, _g1) = repo.begin_tx(isolation).await.unwrap();
                let (mut tx2, _g2) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
                let mut latest = snapshot.clone();
                mutate(&table, &mut tx2, &mut latest, mutation, false).await;
                let outcome = repo.commit_tx(tx2).await.unwrap();
                assert!(outcome.commit_version > tx1.snapshot_version);
                let mut expected = snapshot.clone();
                if staging {
                    // A separate own insert makes a staging store exist while
                    // original ids still exercise committed fallback resolution.
                    let value = row(&table, 70, "hello own").await;
                    let id = table.insert_tx(&value, Some(&mut tx1)).await.unwrap();
                    expected.push((id, 70, true));
                }
                for class in ["counter", "base", "scan"] {
                    assert_oracle(
                        &read(&table, &query(&table, class).await, Some(&tx1)).await,
                        class,
                        &expected,
                    );
                    assert_oracle(
                        &read(&table, &query(&table, class).await, None).await,
                        class,
                        &latest,
                    );
                }
                let interner = table.interner().get().await.unwrap();
                let refs = new_map();
                let ctx = FilterContext::new(interner, &refs);
                let scope = scope(&table).await;
                let f = filter::eq(&*scope, "tag", "yes").unwrap();
                let stream = table
                    .filter_stream_tx(Some(&tx1), 1, &f, &ctx)
                    .await
                    .unwrap();
                futures::pin_mut!(stream);
                let mut actual = Vec::new();
                while let Some(batch) = stream.next().await {
                    for (id, cow) in batch.unwrap() {
                        actual.push((id, cow.into_inner().unwrap()));
                    }
                }
                assert_eq!(actual.len(), expected.len());
                for (id, score, _) in &expected {
                    let body = if *score == 30 {
                        "goodbye"
                    } else if *score == 70 {
                        "hello own"
                    } else {
                        "hello world"
                    };
                    let value = row(&table, *score, body).await;
                    assert!(actual.iter().any(|(rid, v)| rid == id && v == &value));
                }
                let mut ids: Vec<_> = expected.iter().map(|(id, _, _)| *id).collect();
                let inserted = latest
                    .iter()
                    .find(|(id, _, _)| !snapshot.iter().any(|(old, _, _)| old == id));
                if let Some((id, _, _)) = inserted {
                    ids.push(*id);
                }
                ids.push(RecordId::system("missing-b04"));
                let bytes = table.get_many_bytes_tx(&ids, Some(&tx1)).await.unwrap();
                assert_eq!(bytes.len(), ids.len());
                for (position, (_, score, _)) in expected.iter().enumerate() {
                    let value = InnerValue::from_bytes(bytes[position].clone().unwrap()).unwrap();
                    let expected_value =
                        actual.iter().find(|(id, _)| *id == ids[position]).unwrap();
                    assert_eq!(value, expected_value.1, "snapshot score {score}");
                }
                assert!(bytes[expected.len()..].iter().all(Option::is_none));
            }
        }
    }
}

#[tokio::test]
async fn tx_read_shortcut_direct_overlay_insert_update_delete() {
    for isolation in [IsolationLevel::Snapshot, IsolationLevel::Serializable] {
        for mutation in ["insert", "update", "delete"] {
            let (repo, table, snapshot) = fixture(true).await;
            let (mut tx, _guard) = repo.begin_tx(isolation).await.unwrap();
            let mut expected = snapshot.clone();
            mutate(&table, &mut tx, &mut expected, mutation, false).await;
            // Move a nonmatching row INTO FTS, then a matching row OUT.
            // Filtering before overlay merge must not lose entering updates.
            let entering = row(&table, 31, "hello entering").await;
            table
                .update_tx(snapshot[1].0, &entering, Some(&mut tx))
                .await
                .unwrap();
            let leaving = row(&table, 51, "goodbye").await;
            table
                .update_tx(snapshot[2].0, &leaving, Some(&mut tx))
                .await
                .unwrap();
            let scope = scope(&table).await;
            let f = filter::fts(&*scope, "body", "hello", "and").unwrap();
            let interner = table.interner().get().await.unwrap();
            let refs = new_map();
            let ctx = FilterContext::new(interner, &refs);
            let stream = table
                .filter_stream_tx(Some(&tx), 1, &f, &ctx)
                .await
                .unwrap();
            futures::pin_mut!(stream);
            let mut actual = Vec::new();
            while let Some(batch) = stream.next().await {
                actual.extend(
                    batch
                        .unwrap()
                        .into_iter()
                        .map(|(id, cow)| (id, cow.into_inner().unwrap())),
                );
            }
            let mut wanted = vec![(snapshot[1].0, entering.clone())];
            for (id, score, _) in &expected {
                if *id != snapshot[1].0 && *id != snapshot[2].0 {
                    let body = if *score == 5 {
                        "hello staged"
                    } else {
                        "hello world"
                    };
                    wanted.push((*id, row(&table, *score, body).await));
                }
            }
            actual.sort_by_key(|(id, _)| *id);
            wanted.sort_by_key(|(id, _)| *id);
            assert_eq!(actual, wanted);
            let mut ids: Vec<_> = snapshot.iter().map(|(id, _, _)| *id).collect();
            for (id, _, _) in &expected {
                if !ids.contains(id) {
                    ids.push(*id);
                }
            }
            let bytes = table.get_many_bytes_tx(&ids, Some(&tx)).await.unwrap();
            for (id, bytes) in ids.iter().zip(bytes) {
                if *id == snapshot[0].0 && mutation == "delete" {
                    assert!(bytes.is_none());
                } else {
                    let value = InnerValue::from_bytes(bytes.unwrap()).unwrap();
                    let expected_value = if *id == snapshot[2].0 {
                        &leaving
                    } else {
                        &wanted.iter().find(|(rid, _)| rid == id).unwrap().1
                    };
                    assert_eq!(&value, expected_value);
                }
            }
        }
    }
}

#[tokio::test]
async fn tx_read_shortcut_keyset_ties_both_directions() {
    for isolation in [IsolationLevel::Snapshot, IsolationLevel::Serializable] {
        for descending in [false, true] {
            let (repo, table, _) = fixture(true).await;
            let mut ties = Vec::new();
            for _ in 0..3 {
                ties.push(
                    table
                        .insert(&row(&table, 20, "hello tie").await)
                        .await
                        .unwrap(),
                );
            }
            ties.sort_unstable();
            if descending {
                ties.reverse();
            }
            let (mut tx, _guard) = repo.begin_tx(isolation).await.unwrap();
            let staged = table
                .insert_tx(&row(&table, 20, "hello tie").await, Some(&mut tx))
                .await
                .unwrap();
            let cursor = ties[0];
            let mut expected = ties
                .into_iter()
                .chain([staged])
                .filter(|id| {
                    if descending {
                        *id < cursor
                    } else {
                        *id > cursor
                    }
                })
                .collect::<Vec<_>>();
            expected.sort_unstable();
            if descending {
                expected.reverse();
            }
            let scope = scope(&table).await;
            let q = Query::from("t")
                .with_scope(Rc::clone(&scope) as Rc<dyn FieldResolver>)
                .select(["score"]);
            let q = if descending {
                q.order_by_desc("score")
            } else {
                q.order_by_asc("score")
            };
            let q = q
                .after_with_id(
                    vec![DVal::Int(20)],
                    Some(expected.len() as u64),
                    Some(cursor),
                )
                .build()
                .unwrap();
            let result = read(&table, &q, Some(&tx)).await;
            let ids: Vec<_> = result
                .records
                .iter()
                .map(|r| match r {
                    QueryRecord::Projection(_, Some(id)) => *id,
                    _ => panic!("id-bearing projection expected"),
                })
                .collect();
            assert_eq!(ids, expected);
            assert_eq!(scores(&result), vec![20; expected.len()]);
        }
    }
}

#[tokio::test]
async fn tx_read_shortcut_ssi_predicate_survives_scan_gate() {
    for indexed in [false, true] {
        let (repo, table, _) = fixture(indexed).await;
        let (mut reader, _gr) = repo.begin_tx(IsolationLevel::Serializable).await.unwrap();
        let scope = scope(&table).await;
        let q = Query::from("t")
            .with_scope(Rc::clone(&scope) as Rc<dyn FieldResolver>)
            .where_(filter::gte(&*scope, "score", 100).unwrap())
            .build()
            .unwrap();
        assert!(read(&table, &q, Some(&reader)).await.records.is_empty());
        let mut recorded = false;
        reader.predicate_set.with_iter(|dep| {
            recorded |= match dep {
                PredicateDep::IndexRange { table_token, .. } => {
                    indexed && *table_token == table.table_token()
                }
                PredicateDep::TableScan { table_token } => {
                    !indexed && *table_token == table.table_token()
                }
            };
        });
        assert!(recorded);
        // Only Serializable committers publish a write footprint for SSI.
        let (mut writer, _gw) = repo.begin_tx(IsolationLevel::Serializable).await.unwrap();
        table
            .insert_tx(&row(&table, 110, "hello phantom").await, Some(&mut writer))
            .await
            .unwrap();
        repo.commit_tx(writer).await.unwrap();
        assert!(read(&table, &q, Some(&reader)).await.records.is_empty());
        table
            .insert_tx(&row(&table, 90, "hello own").await, Some(&mut reader))
            .await
            .unwrap();
        let committed = repo.commit_tx(reader).await;
        assert!(
            matches!(committed, Err(CommitError::PhantomConflict { .. })),
            "indexed={indexed}: expected PhantomConflict, got {committed:?}"
        );
    }
}

#[tokio::test]
async fn tx_read_shortcut_pessimistic_latest_and_actual_lock_owner() {
    let (repo, table, snapshot) = fixture(true).await;
    // Older contender can wound the reader: this probes the real MVCC lock
    // holder, not merely the transaction's bookkeeping registry.
    let (mut contender, _gc) = repo.begin_tx(IsolationLevel::Pessimistic).await.unwrap();
    let (reader, _gr) = repo.begin_tx(IsolationLevel::Pessimistic).await.unwrap();
    let (mut writer, _gw) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    let mut latest = snapshot.clone();
    mutate(&table, &mut writer, &mut latest, "update", false).await;
    repo.commit_tx(writer).await.unwrap();
    let result = read(&table, &query(&table, "base").await, Some(&reader)).await;
    assert_oracle(&result, "base", &latest);
    assert!(result.stats.as_ref().unwrap().index_used.is_some());
    let key = RecordKey::from_slice(snapshot[0].0.as_bytes());
    assert!(reader
        .locked_keys
        .read_sync(&(table.table_token(), key), |_, _| ())
        .is_some());
    assert!(!reader.is_wounded());
    let update = row(&table, 80, "hello contender").await;
    assert!(table
        .update_tx(snapshot[0].0, &update, Some(&mut contender))
        .await
        .unwrap());
    assert!(
        reader.is_wounded(),
        "query read must own a real Shared lock"
    );
}

#[tokio::test]
async fn tx_read_shortcut_filter_stream_decodable_nonmap_fallback() {
    let (repo, table, _) = fixture(false).await;
    let value = InnerValue::Int(7);
    let bytes = value.to_bytes().unwrap();
    assert!(RecordView::new(&bytes).is_err());
    assert_eq!(InnerValue::from_bytes(bytes).unwrap(), value);
    let id = table.insert(&value).await.unwrap();
    let interner = table.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);
    // Empty conjunction is true even for a non-map record.
    let f = filter::and(Vec::<shamir_engine_query::query::filter::Filter>::new());
    for isolation in [IsolationLevel::Snapshot, IsolationLevel::Serializable] {
        let (tx, _guard) = repo.begin_tx(isolation).await.unwrap();
        let stream = table
            .filter_stream_tx(Some(&tx), 1, &f, &ctx)
            .await
            .unwrap();
        futures::pin_mut!(stream);
        let mut found = false;
        while let Some(batch) = stream.next().await {
            for (rid, cow) in batch.unwrap() {
                if rid == id {
                    assert_eq!(cow.into_inner().unwrap(), value);
                    found = true;
                }
            }
        }
        assert!(
            found,
            "decodable Borrowed row must survive the tree fallback"
        );
    }
}

#[tokio::test]
async fn read_tx_resolves_interactive_overlay_projection_and_order_path() {
    let (repo, table, _) = fixture(false).await;
    let (mut tx, _guard) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    tx.set_implicit(false);
    let scope = overlay_scope(&table, &tx, &["overlay_field"]).await;
    let field = scope
        .field("overlay_field")
        .expect("overlay field in scope");
    stage_overlay_records(&table, &mut tx, field, &[42, 7]).await;
    let interner = table.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);
    let query = Query::from("t")
        .with_scope(Rc::clone(&scope) as Rc<dyn FieldResolver>)
        .select(["overlay_field"])
        .where_(filter::eq(&*scope, "overlay_field", 7).unwrap())
        .order_by_asc("overlay_field")
        .build()
        .unwrap();
    let result = table.read_tx(&query, &ctx, Some(&tx)).await.unwrap();
    assert_eq!(result.records.len(), 1);
    let overlay_rows: Vec<_> = result
        .records
        .iter()
        .map(|record| projected_int(record, "overlay_field"))
        .collect();
    assert_eq!(overlay_rows, vec![7]);
}

#[tokio::test]
async fn read_tx_interactive_overlay_filter_and_order_paths_cover_plain_and_directions() {
    let (repo, table, _) = fixture(false).await;
    let (mut tx, _guard) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    tx.set_implicit(false);
    let scope = overlay_scope(&table, &tx, &["overlay_field"]).await;
    let field = scope
        .field("overlay_field")
        .expect("overlay field in scope");
    stage_overlay_records(&table, &mut tx, field, &[29, 4, 17]).await;
    let interner = table.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);
    let plain = Query::from("t")
        .with_scope(Rc::clone(&scope) as Rc<dyn FieldResolver>)
        .select(["overlay_field"])
        .where_(filter::exists(&*scope, "overlay_field").unwrap())
        .build()
        .unwrap();
    let plain_result = table.read_tx(&plain, &ctx, Some(&tx)).await.unwrap();
    let plain_values = plain_result
        .records
        .iter()
        .map(|r| projected_int(r, "overlay_field"))
        .collect::<Vec<_>>();
    let mut plain_values = plain_values;
    plain_values.sort_unstable();
    assert_eq!(plain_result.records.len(), 3);
    assert_eq!(plain_values, vec![4, 17, 29]);
    for (query, expected) in [
        (
            Query::from("t")
                .with_scope(Rc::clone(&scope) as Rc<dyn FieldResolver>)
                .select(["overlay_field"])
                .where_(filter::exists(&*scope, "overlay_field").unwrap())
                .order_by_asc("overlay_field")
                .build()
                .unwrap(),
            vec![4, 17, 29],
        ),
        (
            Query::from("t")
                .with_scope(Rc::clone(&scope) as Rc<dyn FieldResolver>)
                .select(["overlay_field"])
                .where_(filter::exists(&*scope, "overlay_field").unwrap())
                .order_by_desc("overlay_field")
                .build()
                .unwrap(),
            vec![29, 17, 4],
        ),
    ] {
        let result = table.read_tx(&query, &ctx, Some(&tx)).await.unwrap();
        let values = result
            .records
            .iter()
            .map(|r| projected_int(r, "overlay_field"))
            .collect::<Vec<_>>();
        assert_eq!(values, expected);
    }
}

#[tokio::test]
async fn read_tx_snapshot_keyset_filter_resolves_overlay_field() {
    let (repo, table, _) = fixture(false).await;
    let (mut tx, _guard) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    tx.set_implicit(false);
    let scope = overlay_scope(&table, &tx, &["overlay_rank"]).await;
    let field = scope.field("overlay_rank").expect("overlay field in scope");
    stage_overlay_records(&table, &mut tx, field, &[23, 5, 17]).await;
    let interner = table.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);
    let q = Query::from("t")
        .with_scope(Rc::clone(&scope) as Rc<dyn FieldResolver>)
        .select(["overlay_rank"])
        .where_(filter::and([
            filter::in_(&*scope, "overlay_rank", [5, 17]).unwrap(),
            filter::exists(&*scope, "overlay_rank").unwrap(),
        ]))
        .order_by_asc("overlay_rank")
        .after(vec![DVal::Int(10)], Some(5))
        .build()
        .unwrap();
    let result = table.read_tx(&q, &ctx, Some(&tx)).await.unwrap();
    assert_eq!(result.records.len(), 1);
    assert_eq!(
        result
            .records
            .iter()
            .map(|record| projected_int(record, "overlay_rank"))
            .collect::<Vec<_>>(),
        vec![17]
    );
}

#[tokio::test]
async fn tx_read_shortcut_snapshot_keyset_invalid_id_rejected() {
    let (repo, table, _) = fixture(true).await;
    let interner = table.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);
    let scope = scope(&table).await;
    let q = Query::from("t")
        .with_scope(Rc::clone(&scope) as Rc<dyn FieldResolver>)
        .order_by(OrderByItem::asc(FieldTarget::RecordIdentity))
        .after(vec![DVal::String("cursor".into())], Some(2))
        .build()
        .unwrap();
    for isolation in [IsolationLevel::Snapshot, IsolationLevel::Serializable] {
        let (tx, _guard) = repo.begin_tx(isolation).await.unwrap();
        assert!(matches!(
            table.read_tx(&q, &ctx, Some(&tx)).await,
            Err(DbError::Validation(message)) if message.contains("valid RecordId")
        ));
    }
}

#[tokio::test]
async fn tx_read_shortcut_pessimistic_own_writes_matrix() {
    for isolation in [IsolationLevel::Pessimistic, IsolationLevel::Snapshot] {
        for indexed in [false, true] {
            for class in [
                "counter", "min", "max", "base", "in", "range", "order", "keyset",
            ] {
                for mutation in ["insert", "update", "delete"] {
                    let (repo, table, mut expected) = fixture(indexed).await;
                    let committed = expected.clone();
                    let (mut tx, _guard) = repo.begin_tx(isolation).await.unwrap();
                    mutate(&table, &mut tx, &mut expected, mutation, class == "max").await;
                    let q = query(&table, class).await;
                    let actual = read(&table, &q, Some(&tx)).await;
                    assert_oracle(&actual, class, &expected);
                    assert!(
                        actual.stats.as_ref().unwrap().index_used.is_none(),
                        "{isolation:?} indexed={indexed} {class}/{mutation}"
                    );
                    if indexed || class != "keyset" {
                        let outside = read(&table, &q, None).await;
                        assert_oracle(&outside, class, &committed);
                    } else {
                        let interner = table.interner().get().await.unwrap();
                        let refs = new_map();
                        let ctx = FilterContext::new(interner, &refs);
                        assert!(matches!(
                            table.read_tx(&q, &ctx, None).await,
                            Err(DbError::Validation(message))
                                if message.contains("keyset pagination")
                        ));
                    }
                }
            }
        }
    }
}

#[tokio::test]
async fn tx_read_shortcut_pessimistic_untouched_table_keeps_index() {
    let (repo, table, rows) = fixture(true).await;
    let (tx, _guard) = repo.begin_tx(IsolationLevel::Pessimistic).await.unwrap();
    for class in ["counter", "min", "base", "range", "order", "keyset"] {
        let result = read(&table, &query(&table, class).await, Some(&tx)).await;
        assert_oracle(&result, class, &rows);
        let used = result
            .stats
            .as_ref()
            .and_then(|stats| stats.index_used.as_deref())
            .unwrap_or_else(|| panic!("{class}: no shortcut or index used"));
        let ok = match class {
            "counter" => used == "__record_counter__",
            "min" => used.starts_with("sorted_idx_") && used.ends_with("_min"),
            "base" => used == "tag_idx",
            "range" => used.starts_with("sorted_idx_"),
            "order" => used.ends_with("_first_k"),
            "keyset" => used.ends_with("_keyset"),
            _ => false,
        };
        assert!(ok, "{class}: unexpected plan {used:?}");
    }
}
