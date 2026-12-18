//! Interactive transaction overlay-name regression for HAVING and reads.

use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::{DictError, FieldResolver};
use shamir_query_builder::query::Query;
use shamir_query_builder::select;
use shamir_query_builder::write;
use shamir_query_builder::write::doc;
use shamir_query_types::read::{FieldId, OpSlot, OutputSlot, QueryRecord};
use shamir_query_types::write::DVal;
use shamir_types::access::Actor;
use shamir_types::core::interner::TouchInd;

use crate::query::batch::{
    execute_in_open_tx_unchecked as execute_in_open_tx, open_interactive_tx,
};

use super::super::common::TxTestResolver;
use crate::query::batch::tests::executor::common::test_repo_scope;

/// Field dictionary bound to the REAL interner IDs the inserted table rows
/// carry: the fixture needs the scope before the seed inserts run, so each
/// spelling is interned up front via `touch_ind` against the `users` table's
/// interner (idempotent, so any seed-interned mapping is preserved) and
/// persisted; the scoped builder then lowers to exactly the `InternerKey`
/// ids the stored rows use.
/// String read of `field` on an in-process ID-keyed [`QueryRecord::Full`]
/// row (design §C: rows stay ID-native in-process; `scope` resolves the
/// published [`FieldId`] for the spelling).
fn full_str(record: &QueryRecord, scope: &dyn FieldResolver, field: &str) -> Option<String> {
    let id = scope
        .field(field)
        .unwrap_or_else(|_| panic!("field '{field}' must resolve in the test scope"));
    match record {
        QueryRecord::Full(DVal::Map(map), _) => match map.get(&id) {
            Some(DVal::String(v)) => Some(v.clone()),
            other => panic!("field '{field}' is not a string, got {other:?}"),
        },
        other => panic!("expected an ID-keyed Full row, got {other:?}"),
    }
}

/// Integer read of `field` on an in-process ID-keyed [`QueryRecord::Full`]
/// row.
fn full_i64(record: &QueryRecord, scope: &dyn FieldResolver, field: &str) -> Option<i64> {
    let id = scope
        .field(field)
        .unwrap_or_else(|_| panic!("field '{field}' must resolve in the test scope"));
    match record {
        QueryRecord::Full(DVal::Map(map), _) => match map.get(&id) {
            Some(DVal::Int(v)) => Some(*v),
            other => panic!("field '{field}' is not an i64, got {other:?}"),
        },
        other => panic!("expected an ID-keyed Full row, got {other:?}"),
    }
}

/// Integer read of output slot `slot` on an in-process slot-keyed
/// [`QueryRecord::Projection`] row (grouped/aggregate rows).
fn proj_i64(record: &QueryRecord, slot: u64) -> Option<i64> {
    match record {
        QueryRecord::Projection(map, _) => match map.get(&OutputSlot(slot)) {
            Some(DVal::Int(v)) => Some(*v),
            Some(other) => panic!("output slot {slot} is not an i64, got {other:?}"),
            None => None,
        },
        other => panic!("expected a slot-keyed Projection row, got {other:?}"),
    }
}

/// String read of output slot `slot` on an in-process slot-keyed
/// [`QueryRecord::Projection`] row (group keys).
fn proj_str(record: &QueryRecord, slot: u64) -> Option<String> {
    match record {
        QueryRecord::Projection(map, _) => match map.get(&OutputSlot(slot)) {
            Some(DVal::String(v)) => Some(v.clone()),
            Some(other) => panic!("output slot {slot} is not a string, got {other:?}"),
            None => None,
        },
        other => panic!("expected a slot-keyed Projection row, got {other:?}"),
    }
}

struct RowInternerDict {
    name: FieldId,
    qty: FieldId,
    overlay_group: FieldId,
}

impl RowInternerDict {
    /// Touch and persist the required spellings in the REAL interner, then
    /// read back their registered ids.
    async fn from_table(table: &crate::table::TableManager) -> Self {
        let interner = table.interner().get().await.unwrap();
        let interned = |spelling: &str| -> FieldId {
            let id = match interner.touch_ind(spelling).unwrap() {
                TouchInd::Exists(key) | TouchInd::New(key) => key.id(),
            };
            FieldId::new(id).expect("interner ids are nonzero")
        };
        let dict = Self {
            name: interned("name"),
            qty: interned("qty"),
            overlay_group: interned("overlay_group"),
        };
        table.interner().persist().await.unwrap();
        dict
    }
}

impl FieldResolver for RowInternerDict {
    fn field(&self, name: &str) -> Result<FieldId, DictError> {
        match name {
            "name" => Ok(self.name),
            "qty" => Ok(self.qty),
            "overlay_group" => Ok(self.overlay_group),
            other => Err(DictError::UnknownField(other.to_owned())),
        }
    }
}

#[tokio::test]
async fn interactive_overlay_having_then_projection_filter_and_totals() {
    let repo = crate::repo::RepoInstance::from_factory(
        "test".into(),
        crate::repo::repo_types::BoxRepoFactory::in_memory(),
        vec![crate::table::TableConfig::new("users")],
    )
    .await
    .unwrap();
    let resolver = TxTestResolver { repo: repo.clone() };
    let wire_scope = test_repo_scope(&repo, "main").await;
    let (mut tx, guard) = open_interactive_tx(&repo.core, shamir_tx::IsolationLevel::Snapshot)
        .await
        .unwrap();

    let users = repo.get_table("users").await.unwrap();
    let dict = RowInternerDict::from_table(&users).await;
    let scope = std::rc::Rc::new(dict);

    let mut insert_batch = Batch::new();
    insert_batch
        .try_insert(
            "insert-1",
            write::insert("users").row(
                doc()
                    .set("name", "overlay-name-12")
                    .unwrap()
                    .set("qty", 12)
                    .unwrap()
                    .set("overlay_group", "shared")
                    .unwrap(),
            ),
            scope.as_ref(),
        )
        .unwrap();
    insert_batch
        .try_insert(
            "insert-2",
            write::insert("users").row(
                doc()
                    .set("name", "overlay-name-37")
                    .unwrap()
                    .set("qty", 37)
                    .unwrap()
                    .set("overlay_group", "other")
                    .unwrap(),
            ),
            scope.as_ref(),
        )
        .unwrap();
    insert_batch
        .try_insert(
            "insert-3",
            write::insert("users").row(
                doc()
                    .set("name", "overlay-name-25")
                    .unwrap()
                    .set("qty", 7)
                    .unwrap()
                    .set("overlay_group", "shared")
                    .unwrap(),
            ),
            scope.as_ref(),
        )
        .unwrap();
    execute_in_open_tx(
        &{
            insert_batch.scopes([wire_scope.clone()]);
            insert_batch.build()
        },
        &resolver,
        None,
        None,
        &Actor::System,
        "test",
        &mut tx,
    )
    .await
    .unwrap();

    let mut having = Batch::new();
    having
        .try_query(
            "having_kept",
            Query::from("users")
                .with_scope(scope.clone())
                .select([
                    select::field(&*scope, "overlay_group").unwrap(),
                    select::sum(&*scope, "qty", 1).unwrap(),
                ])
                .group_by("overlay_group")
                .having(
                    shamir_query_builder::filter::eq(&*scope, "overlay_group", "shared").unwrap(),
                ),
        )
        .unwrap();
    let response = execute_in_open_tx(
        &{
            having.scopes([wire_scope.clone()]);
            having.build()
        },
        &resolver,
        None,
        None,
        &Actor::System,
        "test",
        &mut tx,
    )
    .await
    .unwrap();
    let kept = &response.results[&OpSlot(0)].records;
    assert_eq!(kept.len(), 1);
    assert_eq!(proj_str(&kept[0], 0), Some("shared".to_string()));
    // `SUM(qty)` is output slot 1 by declaration order.
    assert_eq!(proj_i64(&kept[0], 1), Some(19));

    let mut reads = Batch::new();
    reads
        .try_query(
            "projected",
            Query::from("users")
                .with_scope(scope.clone())
                .select(["name", "qty", "overlay_group"]),
        )
        .unwrap();
    reads
        .try_query(
            "filtered",
            Query::from("users")
                .with_scope(scope.clone())
                .select(["name", "qty"])
                .where_eq("overlay_group", "shared"),
        )
        .unwrap();
    reads
        .try_query(
            "totals",
            Query::from("users")
                .with_scope(scope.clone())
                .select([
                    select::field(&*scope, "overlay_group").unwrap(),
                    select::count_all(1),
                    select::sum(&*scope, "qty", 2).unwrap(),
                ])
                .group_by("overlay_group"),
        )
        .unwrap();
    let response = execute_in_open_tx(
        &{
            reads.scopes([wire_scope.clone()]);
            reads.build()
        },
        &resolver,
        None,
        None,
        &Actor::System,
        "test",
        &mut tx,
    )
    .await
    .unwrap();
    let projected = &response.results[&OpSlot(0)].records;
    assert_eq!(projected.len(), 3);
    let mut projected_rows = projected
        .iter()
        .map(|r| {
            (
                full_str(r, &*scope, "name").unwrap(),
                full_i64(r, &*scope, "qty").unwrap(),
                full_str(r, &*scope, "overlay_group").unwrap(),
            )
        })
        .collect::<Vec<_>>();
    projected_rows.sort_unstable();
    assert_eq!(
        projected_rows,
        vec![
            ("overlay-name-12".to_owned(), 12, "shared".to_owned()),
            ("overlay-name-25".to_owned(), 7, "shared".to_owned()),
            ("overlay-name-37".to_owned(), 37, "other".to_owned()),
        ]
    );
    let filtered = &response.results[&OpSlot(1)].records;
    assert_eq!(filtered.len(), 2);
    let mut filtered_rows = filtered
        .iter()
        .map(|r| {
            (
                full_str(r, &*scope, "name").unwrap(),
                full_i64(r, &*scope, "qty").unwrap(),
            )
        })
        .collect::<Vec<_>>();
    filtered_rows.sort_unstable();
    assert_eq!(
        filtered_rows,
        vec![
            ("overlay-name-12".to_owned(), 12),
            ("overlay-name-25".to_owned(), 7),
        ]
    );
    let mut total_rows = response.results[&OpSlot(2)]
        .records
        .iter()
        .map(|r| {
            (
                proj_str(r, 0).unwrap(),
                // Output slots: `overlay_group` 0, `COUNT(*)` 1, `SUM(qty)` 2.
                proj_i64(r, 1).unwrap(),
                proj_i64(r, 2).unwrap(),
            )
        })
        .collect::<Vec<_>>();
    total_rows.sort_unstable();
    assert_eq!(
        total_rows,
        vec![("other".to_owned(), 1, 37), ("shared".to_owned(), 2, 19)]
    );
    drop(tx);
    drop(guard);
}
