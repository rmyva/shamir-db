//! Persist-once-per-flush-pass regression tests.
//!
//! `flush_buffers` drains every store (`Store::flush_drain`) and then issues
//! exactly ONE backend-wide durability barrier (`Repo::persist_once`), instead
//! of the old per-store `flush()` loop that fsynced fjall's single per-Database
//! journal once per store. These tests pin the fsync COUNT (via the
//! `FJALL_PERSIST_SYNC_ALL_COUNT` seam) and data durability across reopen.

#![cfg(feature = "fjall")]

use std::sync::atomic::Ordering;
use std::sync::Mutex;

use shamir_collections::TMap;
use shamir_engine::repo::{BoxRepoFactory, RepoInstance};
use shamir_engine::table::TableConfig;
use shamir_query_builder::dict::LocalFieldDictionary;
use shamir_query_builder::write::doc;
use shamir_query_types::read::FieldId;
use shamir_query_types::write::DVal;
use shamir_storage::storage_fjall::{reset_persist_sync_all_count, FJALL_PERSIST_SYNC_ALL_COUNT};
use shamir_types::types::value::QueryValue;
use tempfile::tempdir;
use tokio::runtime::Builder;

// The persist counter is process-global: tests that reset and read it
// serialize on this lock.
static PERSIST_COUNTER: Mutex<()> = Mutex::new(());

fn dval_to_query_value(dval: DVal, dict: &[(String, u64)]) -> QueryValue {
    match dval {
        DVal::Null => QueryValue::Null,
        DVal::Bool(v) => QueryValue::Bool(v),
        DVal::Int(v) => QueryValue::Int(v),
        DVal::Float(v) => QueryValue::F64(v),
        DVal::Binary(v) => QueryValue::Bin(v),
        DVal::String(v) => QueryValue::Str(v),
        DVal::Array(items) => QueryValue::List(
            items
                .into_iter()
                .map(|item| dval_to_query_value(item, dict))
                .collect(),
        ),
        DVal::Map(m) => {
            let mut out: TMap<String, QueryValue> = TMap::default();
            for (id, value) in m {
                let name = dict
                    .iter()
                    .find(|(_, known)| *known == id.get())
                    .expect("field id must come from the table interner scope")
                    .0
                    .clone();
                out.insert(name, dval_to_query_value(value, dict));
            }
            QueryValue::Map(out)
        }
        other => unreachable!("unexpected executable DVal in a literal record: {other:?}"),
    }
}

#[test]
fn flush_buffers_persists_once_per_pass_and_data_survives_reopen() {
    let _serial = PERSIST_COUNTER.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempdir().unwrap();
    let path = dir.path().join("repo");
    let runtime = Builder::new_current_thread().enable_all().build().unwrap();
    let (rid, value, scope, dict) = runtime.block_on(async {
        let repo = RepoInstance::from_factory(
            "persist_once_repo".into(),
            BoxRepoFactory::fjall_raw(&path),
            vec![
                TableConfig::new("a"),
                TableConfig::new("b"),
                TableConfig::new("c"),
            ],
        )
        .await
        .unwrap();
        let table = repo.get_table("a").await.unwrap();
        let permit = repo.write_domain().admit().await.unwrap();
        let mut probe: TMap<String, QueryValue> = TMap::default();
        probe.insert("k".to_string(), QueryValue::Null);
        let probe_inner = table
            .intern_query_value_admitted(&permit, &QueryValue::Map(probe))
            .await
            .unwrap();
        drop(permit);
        let k_id = match probe_inner {
            shamir_types::types::value::InnerValue::Map(m) => {
                m.keys().next().expect("one field key").id()
            }
            _ => unreachable!("intern_query_value_admitted of a map returns a map"),
        };
        let scope = LocalFieldDictionary::from_pairs([("k", FieldId::new(k_id).unwrap())]).unwrap();
        let dict = vec![("k".to_string(), k_id)];
        let request =
            dval_to_query_value(doc().set("k", "v").unwrap().build(&scope).unwrap(), &dict);
        let permit = repo.write_domain().admit().await.unwrap();
        let value = table
            .intern_query_value_admitted(&permit, &request)
            .await
            .unwrap();
        drop(permit);
        let rid = table.insert(&value).await.unwrap();

        // Settle the interner delta FIRST: the table write path does not
        // persist the interner, so without this the interner persist
        // inside `flush_buffers` would run its real chunk write + flush
        // (an extra counted persist). After this call the interner's
        // persist takes its `cur_len == last` no-op fast path.
        let permit = repo.write_domain().admit().await.unwrap();
        table.persist_interner_admitted(&permit).await.unwrap();
        drop(permit);

        // Reset AFTER the write: the write path (and interner persist)
        // may legitimately issue persists of their own — only the flush
        // pass itself is under count.
        reset_persist_sync_all_count();
        repo.flush_buffers().await.unwrap();
        let n = FJALL_PERSIST_SYNC_ALL_COUNT.load(Ordering::Acquire);
        assert_eq!(n, 1, "one full-database persist per flush pass, got {n}");
        (rid, value, scope, dict)
    });
    // All foreground handles were dropped above. Current-thread runtime
    // drop cancels background store owners synchronously, without reopen
    // retries.
    drop(runtime);

    let runtime = Builder::new_current_thread().enable_all().build().unwrap();
    runtime.block_on(async {
        let repo = RepoInstance::from_factory(
            "persist_once_repo".into(),
            BoxRepoFactory::fjall_raw(&path),
            vec![
                TableConfig::new("a"),
                TableConfig::new("b"),
                TableConfig::new("c"),
            ],
        )
        .await
        .expect("all previous stores must be released before reopen");
        repo.recover_v2_inflight().await.unwrap();
        let table = repo.get_table("a").await.unwrap();
        let reopened = table.get(rid).await.unwrap();
        assert_eq!(reopened, value);
        let interner = table
            .info_store_read_view()
            .interner_read_view()
            .await
            .unwrap();
        assert_eq!(
            interner.inner_to_query_value(&reopened).unwrap(),
            dval_to_query_value(doc().set("k", "v").unwrap().build(&scope).unwrap(), &dict)
        );
    });
    drop(runtime);
}

/// `flush_all_history` (truncation gate, retention, seed install, recovery)
/// used to fsync the per-Database journal once per open table; it drains every
/// history store and issues ONE persist.
#[test]
fn flush_all_history_persists_once_for_many_open_tables() {
    let _serial = PERSIST_COUNTER.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempdir().unwrap();
    let path = dir.path().join("repo");
    let runtime = Builder::new_current_thread().enable_all().build().unwrap();
    runtime.block_on(async {
        let repo = RepoInstance::from_factory(
            "history_once_repo".into(),
            BoxRepoFactory::fjall_raw(&path),
            vec![
                TableConfig::new("a"),
                TableConfig::new("b"),
                TableConfig::new("c"),
            ],
        )
        .await
        .unwrap();
        for name in ["a", "b", "c"] {
            repo.get_table(name).await.unwrap();
        }
        reset_persist_sync_all_count();
        repo.flush_all_history().await.unwrap();
        let n = FJALL_PERSIST_SYNC_ALL_COUNT.load(Ordering::Acquire);
        assert_eq!(
            n, 1,
            "one full-database persist for three open tables, got {n}"
        );
    });
    drop(runtime);
}
