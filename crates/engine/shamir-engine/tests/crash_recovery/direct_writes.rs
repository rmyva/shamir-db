//! #2836 — a process that is killed right after its direct writes were
//! acknowledged. They have no WAL entry, so all of it rests on the storage: each
//! batch must have reached the operating system before it was answered.

use std::collections::BTreeSet;

use super::*;

/// Env sentinel: when present the child runs the direct writes and dies.
const CHILD_SENTINEL_DIRECT: &str = "SHAMIR_TEST_CRASH_CHILD_DIRECT";

/// Two rows are settled. Then one is replaced, one removed, and one comes with a
/// field that nobody has named before.
async fn write_and_die(path: PathBuf) {
    let repo = open_repo(&path).await;
    let table = repo.get_table(TABLE).await.unwrap();
    let body = field_id(&repo, &table, "body").await;
    table
        .create_sorted_index("by_body", &["body"])
        .await
        .unwrap();
    let kept = table.insert(&text_record(body, "old")).await.unwrap();
    let gone = table.insert(&text_record(body, "gone")).await.unwrap();
    repo.drainer().drain_all(repo.core()).await.unwrap();
    // From here on nobody stores the marker or a name for them.
    let _no_pass = repo.drainer().pause().acquire().await.expect("drain pause");

    table.set(kept, &text_record(body, "new")).await.unwrap();
    assert!(table.delete(gone).await.unwrap());
    let interner = table.interner().get().await.unwrap();
    let fresh = interner.touch_ind("fresh").unwrap().into_key();
    let row = text_record(fresh.id(), "added");
    table.insert(&row).await.unwrap();
    std::process::abort();
}

/// Child entrypoint, a no-op in the parent.
#[test]
fn child_entrypoint_direct() {
    if std::env::var(CHILD_SENTINEL_DIRECT).is_err() {
        return;
    }
    let path = PathBuf::from(std::env::var(REPO_PATH).expect("child needs REPO_PATH"));
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("child runtime");
    rt.block_on(write_and_die(path));
}

/// Each row as `(field name, text)`.
async fn rows_of(table: &TableManager) -> BTreeSet<(String, String)> {
    let interner = table.interner().get().await.unwrap();
    let mut rows = BTreeSet::new();
    let stream = table.list_stream(256);
    futures::pin_mut!(stream);
    while let Some(batch) = stream.next().await {
        for (_id, row) in batch.expect("list_stream batch") {
            let InnerValue::Map(fields) = row.into_inner().expect("decode record") else {
                panic!("a row without fields");
            };
            for (key, value) in fields {
                let InnerValue::Str(text) = value else {
                    panic!("not a text: {value:?}");
                };
                let name = interner
                    .get_str(&key)
                    .map_or_else(|| format!("no name for id {}", key.id()), |n| n.to_string());
                rows.insert((name, text));
            }
        }
    }
    rows
}

#[tokio::test]
async fn acknowledged_direct_writes_survive_a_kill() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("repo");
    let mut child = tokio::process::Command::new(std::env::current_exe().expect("current_exe"));
    child
        .args([
            "--exact",
            "direct_writes::child_entrypoint_direct",
            "--nocapture",
        ])
        .env(CHILD_SENTINEL_DIRECT, "1")
        .env(REPO_PATH, &path);
    let (status, output) = child_proc::run_crash_child("direct writes", child).await;
    assert!(
        !status.success(),
        "the child must die: {status:?}\n{output}"
    );
    assert!(
        !output.contains("panicked"),
        "the child must reach its end: {output}"
    );

    let repo = open_repo(&path).await;
    let table = repo.get_table(TABLE).await.unwrap();
    let pair = |name: &str, text: &str| (name.to_string(), text.to_string());
    let expected = BTreeSet::from([pair("body", "new"), pair("fresh", "added")]);
    assert_eq!(rows_of(&table).await, expected, "{output}");
    assert_eq!(table.count().await.unwrap(), 2);
    let report = table.verify().await.unwrap();
    assert!(report.is_healthy(), "{report:?}");

    // The next name and the next version are new ones.
    let interner = table.interner().get().await.unwrap();
    let later = interner.touch_ind("later").unwrap().into_key();
    let row = text_record(later.id(), "after");
    table.insert(&row).await.unwrap();
    let expected = BTreeSet::from([
        pair("body", "new"),
        pair("fresh", "added"),
        pair("later", "after"),
    ]);
    assert_eq!(rows_of(&table).await, expected);
}
