//! What a function may do is bounded by the rights and limits of its caller.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use shamir_db::engine::repo::repo_types::BoxRepoFactory;
use shamir_db::engine::repo::RepoConfig;
use shamir_db::engine::table::TableConfig;
use shamir_db::query::batch::BatchRequest;
use shamir_db::ShamirDb;
use shamir_engine::function::{
    FnBatch, FnCtx, FunctionError, FunctionMeta, Params, Security, ShamirFunction, Visibility,
};
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_builder::Query;
use shamir_query_types::batch::{BatchLimits, ExecPolicy};
use shamir_query_types::filter::FilterValue;
use shamir_query_types::wire::codec::wire_encode;
use shamir_types::access::{Actor, ResourceMeta, ResourcePath};
use shamir_types::types::common::new_map;
use shamir_types::types::value::QueryValue;

use crate::scope_util::field_scope;

const DB: &str = "testdb";
const OWNER: Actor = Actor::User(1);
const OTHER: Actor = Actor::User(2);

fn meta(owner: Actor, mode: u16) -> ResourceMeta {
    ResourceMeta {
        owner,
        group: None,
        mode,
    }
}

async fn set_meta(db: &ShamirDb, path: ResourcePath, owner: Actor, mode: u16) {
    db.set_resource_meta(&path, &meta(owner, mode))
        .await
        .expect("resource meta");
}

/// `items` is closed to everybody but its owner.
async fn setup() -> ShamirDb {
    let db = ShamirDb::init_memory().await.expect("database");
    db.create_db(DB).await.expect("create_db");
    let config =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("items"));
    db.add_repo(DB, config).await.expect("add_repo");
    set_meta(&db, ResourcePath::database(DB), Actor::System, 0o755).await;
    set_meta(&db, ResourcePath::store(DB, "main"), Actor::System, 0o755).await;
    set_meta(&db, ResourcePath::table(DB, "main", "items"), OWNER, 0o700).await;
    db
}

async fn register(db: &ShamirDb, name: &str, body: Arc<dyn ShamirFunction>, mode: u16) {
    db.functions().register(name, body).expect("register");
    let mut fields = new_map();
    fields.insert("name".into(), QueryValue::Str(name.into()));
    fields.insert("kind".into(), QueryValue::Str("native".into()));
    let mut record = QueryValue::Map(fields);
    FunctionMeta::new(Visibility::Public, Security::Invoker, vec![], vec![])
        .inject_into(&mut record);
    db.system_store()
        .save_function(name, &record, &meta(OWNER, mode))
        .await
        .expect("catalogue row");
}

struct Counting(Arc<AtomicUsize>);

#[async_trait]
impl ShamirFunction for Counting {
    async fn call(
        &self,
        _ctx: &FnCtx,
        _batch: &FnBatch,
        _params: &Params,
    ) -> Result<QueryValue, FunctionError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(QueryValue::Null)
    }
}

/// `db_execute` with this many reads of `items`.
struct Reads(usize);

#[async_trait]
impl ShamirFunction for Reads {
    async fn call(
        &self,
        ctx: &FnCtx,
        _batch: &FnBatch,
        _params: &Params,
    ) -> Result<QueryValue, FunctionError> {
        let mut request = Batch::new();
        for index in 0..self.0 {
            request.query(format!("q{index}"), Query::from("items").unwrap_build());
        }
        let request = request
            .try_build()
            .map_err(|e| FunctionError::Compute(e.to_string()))?;
        let bytes = wire_encode(&request).map_err(|e| FunctionError::Compute(e.to_string()))?;
        ctx.db_gateway()
            .ok_or_else(|| FunctionError::Compute("no db gateway".into()))?
            .execute(&bytes)
            .await
            .map_err(|e| FunctionError::Compute(e.to_string()))?;
        Ok(QueryValue::Null)
    }
}

/// `db_query` filtering on one field.
struct Filters(&'static str);

#[async_trait]
impl ShamirFunction for Filters {
    async fn call(
        &self,
        ctx: &FnCtx,
        _batch: &FnBatch,
        _params: &Params,
    ) -> Result<QueryValue, FunctionError> {
        let mut key = new_map();
        key.insert(self.0.into(), QueryValue::Int(1));
        ctx.db_gateway()
            .ok_or_else(|| FunctionError::Compute("no db gateway".into()))?
            .query("main", "items", Some(QueryValue::Map(key)))
            .await
            .map_err(|e| FunctionError::Compute(e.to_string()))?;
        Ok(QueryValue::Null)
    }
}

fn call(name: &str) -> BatchRequest {
    let mut batch = Batch::new();
    batch.id(1);
    batch.call("c", name, [] as [FilterValue; 0]);
    batch.try_build().expect("call request")
}

#[tokio::test]
async fn call_without_execute_right_does_not_run_the_function() {
    let db = setup().await;
    let runs = Arc::new(AtomicUsize::new(0));
    register(&db, "closed", Arc::new(Counting(Arc::clone(&runs))), 0o700).await;

    db.execute_as(OTHER, DB, &call("closed"))
        .await
        .expect_err("no x");
    assert_eq!(runs.load(Ordering::SeqCst), 0);

    set_meta(&db, ResourcePath::function("closed"), OWNER, 0o701).await;
    db.execute_as(OTHER, DB, &call("closed"))
        .await
        .expect("x granted");
    assert_eq!(runs.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn renaming_a_function_into_a_closed_folder_is_refused() {
    let db = setup().await;
    let runs = Arc::new(AtomicUsize::new(0));
    register(&db, "mover", Arc::new(Counting(runs)), 0o700).await;
    set_meta(&db, ResourcePath::function("mover"), OTHER, 0o700).await;
    let folder = vec!["vault".to_string()];
    db.create_function_folder_as(&folder, OWNER)
        .await
        .expect("folder");
    let path = ResourcePath::FunctionFolder {
        path: folder.clone(),
    };
    set_meta(&db, path.clone(), OWNER, 0o755).await;

    db.rename_function_as("mover", "vault/mover", OTHER)
        .await
        .expect_err("no w on the folder");
    assert!(db.functions().contains("mover"));
    assert!(!db.functions().contains("vault/mover"));

    set_meta(&db, path, OWNER, 0o757).await;
    db.rename_function_as("mover", "vault/mover", OTHER)
        .await
        .expect("w granted");
    assert!(db.functions().contains("vault/mover"));
}

#[tokio::test]
async fn db_execute_has_the_rights_of_the_caller() {
    let db = setup().await;
    register(&db, "reader", Arc::new(Reads(1)), 0o755).await;

    db.invoke_function_in_db_as(DB, "main", "reader", Params::new(), OTHER)
        .await
        .expect_err("the caller may not read the table");
    db.invoke_function_in_db_as(DB, "main", "reader", Params::new(), OWNER)
        .await
        .expect("the owner may");
}

#[tokio::test]
async fn db_execute_is_held_to_the_limits_of_the_calling_request() {
    let db = setup().await;
    register(&db, "two_reads", Arc::new(Reads(2)), 0o755).await;
    let policy = |max_queries| ExecPolicy {
        caps: BatchLimits {
            max_queries,
            ..BatchLimits::CEILING
        },
        ..ExecPolicy::EMBEDDED
    };

    db.execute_with_policy(OWNER, DB, &call("two_reads"), policy(2))
        .await
        .expect("within the cap");
    db.execute_with_policy(OWNER, DB, &call("two_reads"), policy(1))
        .await
        .expect_err("the function's request exceeds the caller's cap");
}

#[tokio::test]
async fn a_caller_without_dictionary_rights_learns_no_field_names() {
    let db = setup().await;
    field_scope(&db, DB, "main", &["known"]).await;
    set_meta(&db, ResourcePath::store(DB, "main"), Actor::System, 0o700).await;
    register(&db, "by_known", Arc::new(Filters("known")), 0o755).await;
    register(&db, "by_unknown", Arc::new(Filters("unheard_of")), 0o755).await;

    let mut refusals = Vec::new();
    for name in ["by_known", "by_unknown"] {
        let error = db
            .invoke_function_in_db_as(DB, "main", name, Params::new(), OTHER)
            .await
            .expect_err("no access");
        refusals.push(error.to_string());
    }
    assert_eq!(refusals[0], refusals[1]);
}

#[tokio::test]
async fn corrupt_schema_validator_id_is_an_error_that_names_the_table() {
    let db = setup().await;
    let scope = field_scope(&db, DB, "main", &["age", "email"]).await;
    let mut set = Batch::new();
    set.id(2);
    set.scopes([scope.scope.clone()]);
    set.set_table_schema(
        "set",
        ddl::set_table_schema("items").rules([ddl::field(["age"])
            .int()
            .build(scope.resolver.as_ref())
            .expect("rule")]),
    );
    db.execute(DB, &set.try_build().expect("request"))
        .await
        .expect("set schema");

    let mut record = db
        .system_store()
        .load_table_record(DB, "main", "items")
        .await
        .expect("catalogue read")
        .expect("table record");
    let QueryValue::Map(fields) = &mut record else {
        panic!("record is a map");
    };
    fields.insert(
        "schema_validator_id".to_string(),
        QueryValue::Str("not an id".to_string()),
    );
    db.system_store()
        .save_table_meta(&record)
        .await
        .expect("corrupt the record");

    let mut add = Batch::new();
    add.id(3);
    add.scopes([scope.scope.clone()]);
    add.try_add_schema_rule(
        "add",
        ddl::add_schema_rule("items").rule(ddl::field(["email"]).string()),
        scope.resolver.as_ref(),
    )
    .expect("builder");
    let error = db
        .execute(DB, &add.try_build().expect("request"))
        .await
        .expect_err("corrupt id");
    let message = error.to_string();
    assert!(
        message.contains("testdb/main/items") && message.contains("corrupt"),
        "{message}"
    );

    let after = db
        .system_store()
        .load_table_record(DB, "main", "items")
        .await
        .expect("catalogue read")
        .expect("table record");
    assert_eq!(
        after.get("schema_validator_id"),
        record.get("schema_validator_id"),
        "nothing was rewritten"
    );
}
