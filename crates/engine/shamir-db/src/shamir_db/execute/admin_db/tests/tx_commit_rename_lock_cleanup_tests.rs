//! B4 regression: a direct `tx_commit` against a renamed (or name-reused)
//! repository must release the transaction's Level-3 record locks through
//! the ORIGINAL store binding and must not commit into a re-created repo.

use std::rc::Rc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::batch::Isolation;
use shamir_query_builder::ddl;
use shamir_query_builder::dict::FieldResolver;
use shamir_query_builder::filter::eq;
use shamir_query_builder::query::Query;
use shamir_query_builder::write::{doc, Insert, Update, UpdateReturnMode};
use shamir_query_types::read::query_result::QueryResultValue;
use shamir_query_types::read::{OpSlot, OutputSlot, QueryRecord};
use shamir_query_types::write::DVal;

use crate::access::Actor;
use crate::engine::repo::{BoxRepoFactory, RepoConfig};
use crate::engine::table::TableConfig;
use crate::shamir_db::dict_scope::{field_scope, RepoScope};
use crate::shamir_db::execute::{
    TxCallPause, TX_BATCH_TX_ID, TX_COMMIT_CALL_PAUSE, TX_EXECUTE_PIN_PAUSE,
    TX_TEMPORAL_DRAIN_PAUSE,
};
use crate::ShamirDb;

const AWAIT_CAP: Duration = Duration::from_secs(10);

fn dval_str(value: &DVal) -> Option<&str> {
    match value {
        DVal::String(s) => Some(s),
        _ => None,
    }
}

fn marker_str<'a>(rec: &'a QueryRecord, resolver: &dyn FieldResolver) -> Option<&'a str> {
    match rec {
        QueryRecord::Full(DVal::Map(fields), _) => {
            let id = resolver.field("marker").ok()?;
            fields.get(&id).and_then(dval_str)
        }
        QueryRecord::Projection(values, _) => values.get(&OutputSlot(0)).and_then(dval_str),
        _ => None,
    }
}

async fn fixture() -> ShamirDb {
    let home = ShamirDb::init_memory().await.expect("init");
    home.create_db("app").await.expect("create_db");
    home.add_repo(
        "app",
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("rows")),
    )
    .await
    .expect("add_repo");
    home
}

async fn seed(home: &ShamirDb, repo: &str, marker: &str) -> RepoScope {
    let scope = field_scope(home, "app", repo, &["marker"]).await;
    let mut batch = Batch::new();
    batch.scopes([scope.scope.clone()]);
    batch
        .try_insert(
            "ins",
            Insert::with_repo(repo, "rows").row(doc().set("marker", marker).unwrap()),
            scope.resolver.as_ref(),
        )
        .unwrap();
    home.execute("app", &batch.try_build().expect("insert"))
        .await
        .expect("seed row");
    scope
}

/// One update batch: `marker: from -> to` in `repo`.
fn update_batch(
    repo: &str,
    scope: &RepoScope,
    from: &str,
    to: &str,
) -> shamir_query_types::batch::BatchRequest {
    let mut batch = Batch::new();
    batch.scopes([scope.scope.clone()]);
    batch
        .try_update(
            "upd",
            Update::with_repo(repo, "rows")
                .scoped(Rc::clone(&scope.resolver))
                .where_(eq(scope.resolver.as_ref(), "marker", from).unwrap())
                .set(doc().set("marker", to).unwrap())
                .returning(UpdateReturnMode::Changed),
        )
        .unwrap();
    batch.try_build().expect("update")
}

#[tokio::test]
async fn transactional_batch_pins_root_repo_after_begin_before_table_lookup() {
    transactional_repo_swap_case("pessimistic", false).await;
    transactional_repo_swap_case("snapshot", false).await;
}

#[tokio::test]
async fn for_each_own_tx_body_pins_body_repo_before_table_lookup() {
    transactional_repo_swap_case("pessimistic", true).await;
    transactional_repo_swap_case("snapshot", true).await;
}

async fn transactional_repo_swap_case(isolation: &str, wrap_for_each: bool) {
    let home = fixture().await;
    let origin = seed(&home, "main", "origin").await;
    home.add_repo(
        "app",
        RepoConfig::new("other", BoxRepoFactory::in_memory()).add_table(TableConfig::new("rows")),
    )
    .await
    .expect("add replacement repo");
    seed(&home, "other", "replacement").await;
    let (bump_tx, bump_guard, _) = home
        .tx_begin("app", "other", "pessimistic")
        .await
        .expect("begin bump tx on replacement");
    drop(bump_tx);
    drop(bump_guard);

    let mut tx_body = Batch::new();
    if wrap_for_each {
        tx_body.transactional();
        if isolation == "pessimistic" {
            tx_body.isolation(Isolation::Pessimistic);
        } else {
            tx_body.isolation(Isolation::Snapshot);
        }
    }
    tx_body
        .try_query("q", Query::with_repo("main", "rows"))
        .expect("query");
    let tx_body = tx_body.try_build().expect("tx body");

    let request = if wrap_for_each {
        let mut outer = Batch::new();
        outer.for_each("loop", vec![1_i64], 0, tx_body);
        let request = outer.try_build().expect("request");
        assert!(request.scopes.is_empty());
        assert!(!request.transactional);
        request
    } else {
        let mut request = Batch::new();
        request.transactional();
        if isolation == "pessimistic" {
            request.isolation(Isolation::Pessimistic);
        } else {
            request.isolation(Isolation::Snapshot);
        }
        request
            .try_query("q", Query::with_repo("main", "rows"))
            .expect("query");
        request.sub_batch_no_bind("sub", tx_body);
        let request = request.try_build().expect("request");
        assert!(request.scopes.is_empty());
        assert!(request.transactional);
        request
    };

    let pause = TxCallPause::armed();
    let signal = pause.clone();
    let batch_tx_id = Arc::new(AtomicU64::new(0));
    let id_slot = Arc::clone(&batch_tx_id);
    let run_home = home.clone();
    let task = tokio::spawn(TX_BATCH_TX_ID.scope(
        id_slot,
        TX_EXECUTE_PIN_PAUSE.scope(
            signal,
            async move { run_home.execute("app", &request).await },
        ),
    ));
    pause.reached().await;

    home.rename_repo_as("app", "main", "renamed", Actor::System)
        .await
        .expect("rename original");
    home.rename_repo_as("app", "other", "main", Actor::System)
        .await
        .expect("swap replacement into main");
    pause.release();

    let response = task.await.expect("batch task").expect("pinned transaction");
    let origin_tx_id = batch_tx_id.load(Ordering::Acquire);
    assert!(origin_tx_id > 0);
    if wrap_for_each {
        let Some(QueryResultValue::Loop(iterations)) = response.results[&OpSlot(0)].value.as_ref()
        else {
            panic!("expected typed loop iterations");
        };
        assert_eq!(iterations.len(), 1);
        let rows = &iterations[0][&OpSlot(0)].records;
        assert_eq!(rows.len(), 1);
        assert_eq!(
            marker_str(&rows[0], origin.resolver.as_ref()),
            Some("origin")
        );
    } else {
        let rows = &response.results[&OpSlot(0)].records;
        assert_eq!(rows.len(), 1);
        assert_eq!(
            marker_str(&rows[0], origin.resolver.as_ref()),
            Some("origin")
        );
        let Some(QueryResultValue::SubBatch(nested_map)) =
            response.results[&OpSlot(1)].value.as_ref()
        else {
            panic!("expected typed sub-batch value");
        };
        assert_eq!(nested_map.len(), 1);
        let inner_rows = &nested_map.values().next().expect("inner read").records;
        assert_eq!(inner_rows.len(), 1);
        assert_eq!(
            marker_str(&inner_rows[0], origin.resolver.as_ref()),
            Some("origin")
        );
    }
    assert_eq!(markers(&home, "main").await, vec!["replacement"]);
    assert_eq!(markers(&home, "renamed").await, vec!["origin"]);

    let (mut young, young_guard, young_scope) = {
        let scope = field_scope(&home, "app", "main", &["marker"]).await;
        let (tx, guard, _) = home
            .tx_begin("app", "main", "pessimistic")
            .await
            .expect("begin competing tx");
        (tx, guard, scope)
    };
    assert!(young.tx_id.0 > origin_tx_id);
    let request = update_batch("main", &young_scope, "replacement", "replacement-updated");
    home.tx_execute("app", &request, &mut young)
        .await
        .expect("replacement update");
    home.tx_commit("app", "main", young)
        .await
        .expect("competing commit");
    drop(young_guard);
    assert_eq!(markers(&home, "main").await, vec!["replacement-updated"]);
}

#[tokio::test]
async fn transactional_scoped_update_commits_into_declared_repo() {
    scoped_update_swap_case("pessimistic").await;
    scoped_update_swap_case("snapshot").await;
}

async fn scoped_update_swap_case(isolation: &str) {
    let home = fixture().await;
    let scope = seed(&home, "main", "origin").await;
    home.add_repo(
        "app",
        RepoConfig::new("other", BoxRepoFactory::in_memory()).add_table(TableConfig::new("rows")),
    )
    .await
    .expect("add replacement repo");
    seed(&home, "other", "replacement").await;
    let (bump_tx, bump_guard, _) = home
        .tx_begin("app", "other", "pessimistic")
        .await
        .expect("begin bump tx on replacement");
    drop(bump_tx);
    drop(bump_guard);

    let mut request = Batch::new();
    request.transactional();
    if isolation == "pessimistic" {
        request.isolation(Isolation::Pessimistic);
    } else {
        request.isolation(Isolation::Snapshot);
    }
    request.scopes([scope.scope.clone()]);
    request
        .try_update(
            "upd",
            Update::with_repo("main", "rows")
                .scoped(Rc::clone(&scope.resolver))
                .where_(eq(scope.resolver.as_ref(), "marker", "origin").unwrap())
                .set(doc().set("marker", "changed").unwrap())
                .returning(UpdateReturnMode::Changed),
        )
        .expect("scoped update");
    let request = request.try_build().expect("request");
    assert!(!request.scopes.is_empty(), "control must be scoped");

    let pause = TxCallPause::armed();
    let signal = pause.clone();
    let batch_tx_id = Arc::new(AtomicU64::new(0));
    let id_slot = Arc::clone(&batch_tx_id);
    let run_home = home.clone();
    let task = tokio::spawn(TX_BATCH_TX_ID.scope(
        id_slot,
        TX_EXECUTE_PIN_PAUSE.scope(
            signal,
            async move { run_home.execute("app", &request).await },
        ),
    ));
    pause.reached().await;

    home.rename_repo_as("app", "main", "renamed", Actor::System)
        .await
        .expect("rename original");
    home.rename_repo_as("app", "other", "main", Actor::System)
        .await
        .expect("swap replacement into main");
    pause.release();

    task.await.expect("batch task").expect("scoped update");
    let origin_tx_id = batch_tx_id.load(Ordering::Acquire);
    assert!(origin_tx_id > 0);
    assert_eq!(markers(&home, "renamed").await, vec!["changed"]);
    assert_eq!(markers(&home, "main").await, vec!["replacement"]);

    let (mut young, young_guard, young_scope) = {
        let scope = field_scope(&home, "app", "main", &["marker"]).await;
        let (tx, guard, _) = home
            .tx_begin("app", "main", "pessimistic")
            .await
            .expect("begin competing tx");
        (tx, guard, scope)
    };
    assert!(young.tx_id.0 > origin_tx_id);
    let request = update_batch("main", &young_scope, "replacement", "replacement-updated");
    home.tx_execute("app", &request, &mut young)
        .await
        .expect("replacement update");
    home.tx_commit("app", "main", young)
        .await
        .expect("competing commit");
    drop(young_guard);
    assert_eq!(markers(&home, "main").await, vec!["replacement-updated"]);
}

#[tokio::test]
async fn nontransactional_create_repo_then_transactional_child_succeeds() {
    let home = fixture().await;
    let mut tx_child = Batch::new();
    tx_child.transactional();
    tx_child
        .try_query("q", Query::with_repo("fresh", "rows"))
        .expect("child query");
    let tx_child = tx_child.try_build().expect("tx child");

    let mut parent = Batch::new();
    parent.create_repo("mk", ddl::create_repo("fresh").tables(["rows"]).build());
    parent.sub_batch_no_bind("tx", tx_child);
    let request = parent.try_build().expect("parent request");

    let response = home
        .execute("app", &request)
        .await
        .expect("create repo then transactional child must succeed");
    let Some(QueryResultValue::SubBatch(nested_map)) = response.results[&OpSlot(1)].value.as_ref()
    else {
        panic!("expected typed sub-batch value");
    };
    assert_eq!(nested_map.len(), 1);
    assert!(nested_map
        .values()
        .next()
        .expect("child")
        .records
        .is_empty());
}

#[tokio::test]
async fn nontransactional_sibling_after_own_tx_for_each_uses_live_repo() {
    let home = fixture().await;
    let origin = seed(&home, "main", "origin").await;
    home.add_repo(
        "app",
        RepoConfig::new("other", BoxRepoFactory::in_memory()).add_table(TableConfig::new("rows")),
    )
    .await
    .expect("add replacement repo");
    let replacement = seed(&home, "other", "replacement").await;

    let mut tx_body = Batch::new();
    tx_body.transactional();
    tx_body
        .try_query("q", Query::with_repo("main", "rows"))
        .expect("body query");
    let tx_body = tx_body.try_build().expect("tx body");

    let mut parent = Batch::new();
    parent.for_each("loop", vec![1_i64], 0, tx_body);
    parent
        .try_query("after", Query::with_repo("main", "rows"))
        .expect("sibling query");
    let request = parent.try_build().expect("parent request");
    assert!(request.scopes.is_empty());
    assert!(!request.transactional);

    let pause = TxCallPause::armed();
    let signal = pause.clone();
    let run_home = home.clone();
    let task = tokio::spawn(TX_EXECUTE_PIN_PAUSE.scope(signal, async move {
        run_home.execute("app", &request).await
    }));
    pause.reached().await;

    home.rename_repo_as("app", "main", "renamed", Actor::System)
        .await
        .expect("rename original");
    home.rename_repo_as("app", "other", "main", Actor::System)
        .await
        .expect("swap replacement into main");
    pause.release();

    let response = task.await.expect("batch task").expect("parent batch");
    let Some(QueryResultValue::Loop(iterations)) = response.results[&OpSlot(0)].value.as_ref()
    else {
        panic!("expected typed loop iterations");
    };
    assert_eq!(iterations.len(), 1);
    let loop_rows = &iterations[0][&OpSlot(0)].records;
    assert_eq!(loop_rows.len(), 1);
    assert_eq!(
        marker_str(&loop_rows[0], origin.resolver.as_ref()),
        Some("origin")
    );
    let sibling_rows = &response.results[&OpSlot(1)].records;
    assert_eq!(sibling_rows.len(), 1);
    assert_eq!(
        marker_str(&sibling_rows[0], replacement.resolver.as_ref()),
        Some("replacement")
    );
}

#[tokio::test]
async fn nontransactional_temporal_read_drains_same_repo_as_table() {
    let home = fixture().await;
    let origin = seed(&home, "main", "origin").await;
    home.add_repo(
        "app",
        RepoConfig::new("other", BoxRepoFactory::in_memory()).add_table(TableConfig::new("rows")),
    )
    .await
    .expect("add replacement repo");
    seed(&home, "other", "replacement").await;
    let origin_ptr = Arc::as_ptr(
        home.get_db("app")
            .expect("db")
            .get_repo("main")
            .expect("main")
            .write_domain(),
    ) as usize;

    let mut request = Batch::new();
    request
        .try_query("q", Query::with_repo("main", "rows").as_of_version(1))
        .expect("temporal query");
    let request = request.try_build().expect("request");
    assert!(request.scopes.is_empty());
    assert!(!request.transactional);

    let pause = TxCallPause::armed();
    let signal = pause.clone();
    let observed = Arc::new(AtomicUsize::new(0));
    let drain_state = (signal, Arc::clone(&observed));
    let run_home = home.clone();
    let task = tokio::spawn(TX_TEMPORAL_DRAIN_PAUSE.scope(drain_state, async move {
        run_home.execute("app", &request).await
    }));
    pause.reached().await;

    home.rename_repo_as("app", "main", "renamed", Actor::System)
        .await
        .expect("rename original");
    home.rename_repo_as("app", "other", "main", Actor::System)
        .await
        .expect("swap replacement into main");
    pause.release();

    let response = task.await.expect("temporal task").expect("temporal read");
    assert_eq!(observed.load(Ordering::Acquire), origin_ptr);
    let rows = &response.results[&OpSlot(0)].records;
    assert_eq!(rows.len(), 1);
    assert_eq!(
        marker_str(&rows[0], origin.resolver.as_ref()),
        Some("origin")
    );
    assert_eq!(markers(&home, "main").await, vec!["replacement"]);
}

async fn markers(home: &ShamirDb, repo: &str) -> Vec<String> {
    let scope = field_scope(home, "app", repo, &["marker"]).await;
    let mut read = Batch::new();
    read.scopes([scope.scope.clone()]);
    read.try_query("q", Query::with_repo(repo, "rows")).unwrap();
    let response = home
        .execute("app", &read.try_build().expect("read"))
        .await
        .expect("read");
    response.results[&OpSlot(0)]
        .records
        .iter()
        .filter_map(|rec| marker_str(rec, scope.resolver.as_ref()).map(str::to_string))
        .collect()
}

async fn raw_records(home: &ShamirDb, repo: &str) -> Vec<QueryRecord> {
    let mut read = Batch::new();
    read.try_query("q", Query::with_repo(repo, "rows")).unwrap();
    let response = home
        .execute("app", &read.try_build().expect("scopeless read"))
        .await
        .expect("scopeless read");
    response.results[&OpSlot(0)].records.clone()
}

/// Open a pessimistic tx and stage `marker: from -> to` inside it.
async fn staged_update_tx(
    home: &ShamirDb,
    repo: &str,
    from: &str,
    to: &str,
) -> (
    crate::engine::tx::TxContext,
    crate::engine::tx::SnapshotGuard,
    RepoScope,
) {
    let scope = field_scope(home, "app", repo, &["marker"]).await;
    let (mut tx, guard, _) = home
        .tx_begin("app", repo, "pessimistic")
        .await
        .expect("begin");
    let request = update_batch(repo, &scope, from, to);
    home.tx_execute("app", &request, &mut tx)
        .await
        .expect("stage update");
    (tx, guard, scope)
}

#[tokio::test]
async fn replaced_repo_update_is_refused_before_locking_or_changing_rows() {
    let home = fixture().await;
    seed(&home, "main", "v1").await;
    let (mut tx, guard, _) = home
        .tx_begin("app", "main", "pessimistic")
        .await
        .expect("begin");

    home.rename_repo_as("app", "main", "renamed", Actor::System)
        .await
        .expect("rename");
    home.add_repo(
        "app",
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("rows")),
    )
    .await
    .expect("recreate main");
    seed(&home, "main", "replacement").await;

    let scope = field_scope(&home, "app", "main", &["marker"]).await;
    let request = update_batch("main", &scope, "replacement", "changed");
    let error = home
        .tx_execute("app", &request, &mut tx)
        .await
        .expect_err("replacement repo must not run in the old tx");
    assert_eq!(error.code(), Some("tx_wrong_repo"));
    assert!(tx.locked_keys.is_empty());
    assert_eq!(markers(&home, "main").await, vec!["replacement"]);
    assert_eq!(markers(&home, "renamed").await, vec!["v1"]);
    drop(tx);
    drop(guard);
}

#[tokio::test]
async fn foreign_repo_batch_is_refused_and_main_tx_commits_no_rows() {
    let home = fixture().await;
    home.add_repo(
        "app",
        RepoConfig::new("other", BoxRepoFactory::in_memory()).add_table(TableConfig::new("rows")),
    )
    .await
    .expect("add other");
    let other = field_scope(&home, "app", "other", &["marker"]).await;
    let mut request = Batch::new();
    request.scopes([other.scope.clone()]);
    request
        .try_insert(
            "ins",
            Insert::with_repo("other", "rows").row(doc().set("marker", "foreign").unwrap()),
            other.resolver.as_ref(),
        )
        .unwrap();
    let request = request.try_build().expect("insert");

    let (mut tx, guard, _) = home
        .tx_begin("app", "main", "snapshot")
        .await
        .expect("begin");
    let error = home
        .tx_execute("app", &request, &mut tx)
        .await
        .expect_err("foreign repo must not run in main tx");
    assert_eq!(error.code(), Some("tx_wrong_repo"));
    home.tx_commit("app", "main", tx)
        .await
        .expect("commit unmodified tx");
    drop(guard);

    assert!(raw_records(&home, "main").await.is_empty());
    assert!(raw_records(&home, "other").await.is_empty());
}

#[tokio::test]
async fn interactive_write_and_scopeless_snapshot_read_work() {
    let home = fixture().await;
    let scope = field_scope(&home, "app", "main", &["marker"]).await;
    let request = {
        let mut batch = Batch::new();
        batch.scopes([scope.scope.clone()]);
        batch
            .try_insert(
                "ins",
                Insert::with_repo("main", "rows").row(doc().set("marker", "v1").unwrap()),
                scope.resolver.as_ref(),
            )
            .unwrap();
        batch.try_build().expect("insert")
    };
    let (mut tx, guard, _) = home
        .tx_begin("app", "main", "snapshot")
        .await
        .expect("begin");
    home.tx_execute("app", &request, &mut tx)
        .await
        .expect("interactive write");
    home.tx_commit("app", "main", tx).await.expect("commit");
    drop(guard);

    assert_eq!(markers(&home, "main").await, vec!["v1"]);
    let (mut read_tx, read_guard, _) = home
        .tx_begin("app", "main", "snapshot")
        .await
        .expect("read tx begin");
    let mut read = Batch::new();
    read.try_query("q", Query::with_repo("main", "rows"))
        .unwrap();
    let response = home
        .tx_execute(
            "app",
            &read.try_build().expect("scopeless read"),
            &mut read_tx,
        )
        .await
        .expect("scopeless snapshot read");
    assert_eq!(response.results[&OpSlot(0)].records.len(), 1);
    home.tx_commit("app", "main", read_tx)
        .await
        .expect("read tx commit");
    drop(read_guard);
}

/// A younger pessimistic tx stages `from -> to` on `repo`. Returns an error
/// if the key is still held: a stranded Level-3 lock blocks it past the cap.
async fn younger_takes_key(home: &ShamirDb, repo: &str, from: &str, to: &str) {
    let (mut young, young_guard, scope) = {
        let scope = field_scope(home, "app", repo, &["marker"]).await;
        let (tx, guard, _) = home
            .tx_begin("app", repo, "pessimistic")
            .await
            .expect("younger begin");
        (tx, guard, scope)
    };
    let request = update_batch(repo, &scope, from, to);
    tokio::time::timeout(AWAIT_CAP, home.tx_execute("app", &request, &mut young))
        .await
        .expect("the stranded lock was released: the younger tx acquires the key")
        .expect("stage young update");
    home.tx_commit("app", repo, young)
        .await
        .expect("young commit");
    drop(young_guard);
}

/// A tx opened against `main`, updated, then `main` renamed: the direct
/// COMMIT by the old name refuses AND its pessimistic lock on the row is
/// released — a younger tx acquires the same key within the cap, and the
/// aborted commit's write never landed.
#[tokio::test]
async fn commit_after_rename_releases_locks_and_refuses() {
    let home = fixture().await;
    seed(&home, "main", "v1").await;

    let (tx, guard, _scope) = staged_update_tx(&home, "main", "v1", "v2").await;
    home.rename_repo_as("app", "main", "renamed", Actor::System)
        .await
        .expect("rename");
    let _err = home
        .tx_commit("app", "main", tx)
        .await
        .expect_err("refused");
    drop(guard);

    // The aborted commit wrote nothing: the intended row still holds `v1`.
    assert_eq!(markers(&home, "renamed").await, vec!["v1".to_string()]);

    younger_takes_key(&home, "renamed", "v1", "v3").await;
    assert_eq!(markers(&home, "renamed").await, vec!["v3".to_string()]);
}

/// Control: without the rename the same commit path commits normally.
#[tokio::test]
async fn commit_without_rename_still_committed() {
    let home = fixture().await;
    seed(&home, "main", "v1").await;

    let (tx, guard, _scope) = staged_update_tx(&home, "main", "v1", "v2").await;
    home.tx_commit("app", "main", tx).await.expect("commit");
    drop(guard);

    assert_eq!(markers(&home, "main").await, vec!["v2".to_string()]);
}

/// Name reuse: after `main` -> `renamed`, a NEW repository is created under
/// `main`. The direct COMMIT of the old tx by the reused name refuses
/// (identity check), releases the locks through the original binding, and
/// writes nothing into either repository.
#[tokio::test]
async fn commit_into_recreated_name_is_refused_and_releases() {
    let home = fixture().await;
    seed(&home, "main", "v1").await;

    let (tx, guard, _scope) = staged_update_tx(&home, "main", "v1", "v2").await;
    home.rename_repo_as("app", "main", "renamed", Actor::System)
        .await
        .expect("rename");
    home.add_repo(
        "app",
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("rows")),
    )
    .await
    .expect("recreate main");
    let _err = home
        .tx_commit("app", "main", tx)
        .await
        .expect_err("refused");
    drop(guard);

    // The original data lives in `renamed`, untouched.
    assert_eq!(markers(&home, "renamed").await, vec!["v1".to_string()]);
    // The re-created repository is empty: nothing was committed into it.
    assert!(markers(&home, "main").await.is_empty());
    // The stranded lock was released: a younger pessimistic tx takes the key.
    younger_takes_key(&home, "renamed", "v1", "v3").await;
    assert_eq!(markers(&home, "renamed").await, vec!["v3".to_string()]);
}

async fn commit_followup_update(home: &ShamirDb, repo: &str, from: &str, to: &str) {
    let (tx, guard, _) = staged_update_tx(home, repo, from, to).await;
    home.tx_commit("app", repo, tx)
        .await
        .expect("follow-up commit");
    drop(guard);
}

async fn dropped_commit_case(rename: bool, poll_once: bool) {
    let home = fixture().await;
    seed(&home, "main", "v1").await;
    let (tx, guard, _) = staged_update_tx(&home, "main", "v1", "v2").await;
    let target = if rename { "renamed" } else { "main" };
    let pause = TxCallPause::armed();
    let mut commit =
        Box::pin(TX_COMMIT_CALL_PAUSE.scope(pause.clone(), home.tx_commit("app", "main", tx)));

    if poll_once {
        assert!(futures::poll!(commit.as_mut()).is_pending());
        pause.reached().await;
    }
    if rename {
        home.rename_repo_as("app", "main", "renamed", Actor::System)
            .await
            .expect("rename");
        home.add_repo(
            "app",
            RepoConfig::new("main", BoxRepoFactory::in_memory())
                .add_table(TableConfig::new("rows")),
        )
        .await
        .expect("recreate main");
    }
    drop(commit);
    drop(guard);
    if rename {
        assert!(markers(&home, "main").await.is_empty());
    }
    assert_eq!(markers(&home, target).await, vec!["v1"]);
    commit_followup_update(&home, target, "v1", "v3").await;
    assert_eq!(markers(&home, target).await, vec!["v3"]);
}

#[tokio::test]
async fn dropped_unpolled_commit_releases_locks_with_and_without_rename() {
    dropped_commit_case(false, false).await;
    dropped_commit_case(true, false).await;
}

#[tokio::test]
async fn dropped_polled_commit_releases_locks_with_and_without_rename() {
    dropped_commit_case(false, true).await;
    dropped_commit_case(true, true).await;
}

#[tokio::test]
async fn tx_execute_keeps_the_checked_unscoped_repo_across_name_reuse() {
    let home = fixture().await;
    let origin_scope = seed(&home, "main", "origin").await;
    home.add_repo(
        "app",
        RepoConfig::new("other", BoxRepoFactory::in_memory()).add_table(TableConfig::new("rows")),
    )
    .await
    .expect("add other repo");
    seed(&home, "other", "replacement").await;

    let (mut tx, guard, _) = home
        .tx_begin("app", "main", "pessimistic")
        .await
        .expect("begin origin tx");
    let origin_tx_id = tx.tx_id.0;
    let (other_tx, other_guard, _) = home
        .tx_begin("app", "other", "pessimistic")
        .await
        .expect("begin empty tx on other repo");
    drop(other_tx);
    drop(other_guard);

    let mut read = Batch::new();
    read.try_query("q", Query::with_repo("main", "rows"))
        .expect("build unscoped read");
    let request = read.try_build().expect("build request");

    let pause = TxCallPause::armed();
    let signal = pause.clone();
    let execute_home = home.clone();
    let task = tokio::spawn(TX_EXECUTE_PIN_PAUSE.scope(signal, async move {
        let response = execute_home.tx_execute("app", &request, &mut tx).await?;
        execute_home.tx_commit("app", "renamed", tx).await?;
        drop(guard);
        Ok::<_, crate::query::batch::BatchError>(response)
    }));
    pause.reached().await;

    home.rename_repo_as("app", "main", "renamed", Actor::System)
        .await
        .expect("move origin away");
    home.rename_repo_as("app", "other", "main", Actor::System)
        .await
        .expect("move replacement into the name");
    pause.release();
    let response = task
        .await
        .expect("tx execute task")
        .expect("the checked origin instance remains pinned");
    let rows = &response.results[&OpSlot(0)].records;
    assert_eq!(rows.len(), 1);
    assert_eq!(
        marker_str(&rows[0], origin_scope.resolver.as_ref()),
        Some("origin")
    );
    assert_eq!(markers(&home, "main").await, vec!["replacement"]);
    let (mut competing_tx, competing_guard, _) = home
        .tx_begin("app", "main", "pessimistic")
        .await
        .expect("begin competing tx on replacement repo");
    let competing_scope = field_scope(&home, "app", "main", &["marker"]).await;
    assert!(competing_tx.tx_id.0 > origin_tx_id);
    let request = update_batch(
        "main",
        &competing_scope,
        "replacement",
        "replacement-updated",
    );
    home.tx_execute("app", &request, &mut competing_tx)
        .await
        .expect("replacement update");
    home.tx_commit("app", "main", competing_tx)
        .await
        .expect("commit replacement update");
    drop(competing_guard);
    assert_eq!(markers(&home, "main").await, vec!["replacement-updated"]);
}

/// Cancellation regression (#2665 item 3): dropping the commit future while
/// its missing-repo cleanup release is SUSPENDED (the key's lock-state mutex
/// held by the `test_hold_key_state_while` seam) must still free the lock —
/// the armed [`crate::engine::tx::TxLockGuard`] finishes the release on a
/// detached task. A younger pessimistic tx contending for the key acquires
/// it within the cap.
#[tokio::test]
async fn dropped_commit_future_releases_locks_on_missing_repo() {
    let home = fixture().await;
    seed(&home, "main", "v1").await;

    let (tx, guard, _scope) = staged_update_tx(&home, "main", "v1", "v2").await;
    drop(guard);

    // The first (only) locked record, routed through the tx's ORIGINAL
    // store binding.
    let mut first: Option<(u64, shamir_storage::types::RecordKey)> = None;
    tx.locked_keys.iter_sync(|(token, key), _| {
        first = Some((*token, key.clone()));
        false
    });
    let (token, key) = first.expect("the staged update locked a record");
    let store = tx
        .lock_stores()
        .and_then(|stores| stores.read_sync(&token, |_, mvcc| mvcc.clone()))
        .expect("the tx keeps its origin store binding");

    home.rename_repo_as("app", "main", "renamed", Actor::System)
        .await
        .expect("rename");

    // Poll the commit future ONCE while the key's state mutex is held by the
    // seam: it must suspend inside the release, then be dropped there — the
    // deterministic cancellation point.
    let mut commit = Box::pin(home.tx_commit("app", "main", tx));
    store
        .test_hold_key_state_while(key, async {
            assert!(futures::poll!(commit.as_mut()).is_pending());
            drop(commit);
        })
        .await;

    // The cancelled commit's cleanup finished: the younger tx takes the key,
    // and the aborted commit's write never landed.
    younger_takes_key(&home, "renamed", "v1", "v3").await;
    assert_eq!(markers(&home, "renamed").await, vec!["v3".to_string()]);
}
