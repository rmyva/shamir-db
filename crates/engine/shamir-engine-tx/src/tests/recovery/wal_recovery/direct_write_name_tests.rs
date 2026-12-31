//! #2836 — the field names of an acknowledged direct write. The row holds their
//! ids alone, and no WAL entry carries the names.

use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

use crate::table::TableManager;
use crate::tx::tests::recovery::direct_write_reopen_tests::{named_row, open, row, runtime};

#[derive(Clone, Copy, Debug)]
enum Way {
    Insert,
    Set,
    Batch,
}

/// The names as a reader of the row sees them.
async fn names_of(table: &TableManager, id: RecordId) -> Vec<String> {
    let InnerValue::Map(fields) = table.get(id).await.unwrap() else {
        panic!("the row has no fields");
    };
    let interner = table.interner().get().await.unwrap();
    fields
        .keys()
        .map(|key| match interner.get_str(key) {
            Some(name) => name.to_string(),
            None => format!("no name for id {}", key.id()),
        })
        .collect()
}

/// Red while a direct write left its new names in memory: after the stop the
/// row had an id without a name, and the next new name got this id, so the old
/// row showed the field of another one.
#[test]
fn a_new_name_of_a_direct_write_is_there_after_a_stop() {
    for way in [Way::Insert, Way::Set, Way::Batch] {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("repo");
        let before = runtime();
        let (written, no_pass) = before.block_on(async {
            let repo = open(&path, &["t"]).await;
            let table = repo.get_table("t").await.unwrap();
            let known = table.insert(&row(&table, 1).await).await.unwrap();
            // Nobody else stores the names before the stop.
            let no_pass = repo.drainer().test_replaying_lock().await;
            let value = named_row(&table, "first_new", 2).await;
            let written = match way {
                Way::Insert => table.insert(&value).await.unwrap(),
                Way::Set => {
                    table.set(known, &value).await.unwrap();
                    known
                }
                Way::Batch => table.insert_many(&[value]).await.unwrap()[0],
            };
            (written, no_pass)
        });
        drop(before);
        drop(no_pass);

        let after = runtime();
        after.block_on(async {
            let repo = open(&path, &["t"]).await;
            let table = repo.get_table("t").await.unwrap();
            assert_eq!(names_of(&table, written).await, ["first_new"], "{way:?}");
            let value = named_row(&table, "second_new", 3).await;
            let later = table.insert(&value).await.unwrap();
            assert_eq!(names_of(&table, later).await, ["second_new"], "{way:?}");
            assert_eq!(names_of(&table, written).await, ["first_new"], "{way:?}");
        });
        drop(after);
    }
}
