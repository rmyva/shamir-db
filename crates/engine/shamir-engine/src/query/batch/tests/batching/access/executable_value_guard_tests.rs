use futures::StreamExt;
use shamir_collections::TMap;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_query_builder::query::Query;
use shamir_query_builder::write::{doc, insert};
use shamir_query_types::batch::{
    BatchLimits, BatchOp, BatchRequest, ForEachOp, QueryEntry, SubBatchOp,
};
use shamir_query_types::filter::{
    check_select_expr_depth, Cond, Filter, FilterValue, ValueCompareOp,
};
use shamir_query_types::read::{
    BindingSlot, FieldId, FieldTarget, IdPath, OpSlot, OutputSlot, ReadQuery, Select, SelectExpr,
    SelectExprValue, SelectItem,
};
use shamir_types::access::Actor;
use shamir_types::types::common::new_map;
use std::rc::Rc;

use crate::db_instance::db_instance::DbInstance;
use crate::query::batch::{execute_batch_unchecked as execute_batch, BatchResolver, TableResolver};
use crate::query::TableRef;
use crate::repo::repo_types::BoxRepoFactory;
use crate::repo::RepoConfig;
use crate::table::{TableConfig, TableManager};
use crate::tx::RepoCore;
use shamir_storage::error::{DbError, DbResult};

struct TestResolver {
    db: DbInstance,
}

#[async_trait::async_trait]
impl TableResolver for TestResolver {
    async fn resolve(&self, table_ref: &TableRef) -> DbResult<TableManager> {
        self.db.get_table("default", &table_ref.table).await
    }
}

#[async_trait::async_trait]
impl BatchResolver for TestResolver {
    async fn resolve_repo(&self, _repo_name: &str) -> DbResult<RepoCore> {
        self.db
            .get_repo("default")
            .map(|repo| repo.core.clone())
            .ok_or_else(|| DbError::NotFound("repo 'default' not found".into()))
    }
}

async fn setup() -> TestResolver {
    let repo_config = RepoConfig {
        name: "default".to_string(),
        factory: BoxRepoFactory::in_memory(),
        tables: vec![TableConfig::new("users"), TableConfig::new("orders")],
    };
    let db = DbInstance::with_repos(vec![repo_config]).await.unwrap();
    TestResolver { db }
}

/// Test dictionary scope for the fluent `Query` builder: every read in this
/// module is a bare table scan whose `Filter`s are already built on numeric
/// [`FieldTarget`] IDs, so an empty (fixed-id) dictionary suffices — it
/// exists only so `try_query`'s lowering has a scope to run against.
fn scope() -> Rc<dyn FieldResolver> {
    let mut dict = LocalFieldDictionary::new();
    dict.touch("x", FieldId::new(1).unwrap()).unwrap();
    dict.touch("name", FieldId::new(2).unwrap()).unwrap();
    Rc::new(dict)
}

/// Intern `names` against the owning `users` table's REAL interner and
/// return a dictionary whose FieldIds are the published interner ids —
/// required for the test that actually EXECUTES a write carrying the
/// textual spelling `"name"` (a guessed fixed id would key the row under
/// the wrong field). Raw validator-only [`FieldTarget`] fixtures don't
/// need this.
async fn interned_scope(db: &DbInstance) -> LocalFieldDictionary {
    let tbl = db.get_table("default", "users").await.unwrap();
    let interner = tbl.interner().get().await.unwrap();
    let mut dict = LocalFieldDictionary::new();
    for name in ["x", "name"] {
        let key = interner
            .touch_ind(name)
            .unwrap_or_else(|_| panic!("failed to intern field {name:?}"))
            .into_key();
        dict.touch(
            name,
            FieldId::new(key.id()).unwrap_or_else(|| panic!("field {name:?} has id 0")),
        )
        .unwrap();
    }
    tbl.interner().persist().await.unwrap();
    dict
}

/// A one-segment source [`FieldTarget`] over a numeric [`FieldId`] — the FK1
/// raw-wire field form.
fn source(id: FieldId) -> FieldTarget {
    FieldTarget::Source(IdPath::new(vec![id]).unwrap())
}

fn nested_cond(depth: usize) -> FilterValue {
    let mut value = FilterValue::Int(1);
    for _ in 0..depth {
        value = FilterValue::Cond {
            cond: Box::new(Cond::new(
                Filter::ValueCompare {
                    left: FilterValue::Int(1),
                    cmp: ValueCompareOp::Eq,
                    right: FilterValue::Int(1),
                },
                value,
                FilterValue::Int(0),
            )),
        };
    }
    value
}

fn batch_with(queries: TMap<OpSlot, QueryEntry>) -> BatchRequest {
    BatchRequest::default()
        .with_id(9)
        .with_name(None)
        .with_transactional(false)
        .with_isolation(None)
        .with_visibility_wait(None)
        .with_durability(None)
        .with_index_visibility(None)
        .with_queries(queries)
        .with_return_all(true)
        .with_return_only(None)
        .with_limits(BatchLimits::default())
        .with_interner_epochs(Default::default())
        .with_scopes(Vec::new())
}

fn entry(op: BatchOp) -> QueryEntry {
    QueryEntry {
        op,
        return_result: true,
        abort_on_skip: false,
        after: Vec::new(),
        when: None,
    }
}

#[tokio::test]
async fn rv_engine_c1a53a7a_rejects_deep_foreach_over_even_with_empty_body() {
    let resolver = setup().await;
    let mut queries = new_map();
    queries.insert(
        OpSlot(0),
        entry(BatchOp::ForEach(ForEachOp {
            over: nested_cond(70),
            bind_row: BindingSlot(0),
            batch: batch_with(new_map()),
        })),
    );
    let error = execute_batch(
        &batch_with(queries),
        &resolver,
        None,
        None,
        Actor::System,
        "test",
    )
    .await
    .expect_err("over's nested conditional depth must fail before iteration");
    assert!(
        error.to_string().contains("filter nesting depth exceeds"),
        "{error}"
    );
}

#[tokio::test]
async fn rv_engine_c1a53a7a_rejects_invalid_patterns_in_bind_and_select_args() {
    let resolver = setup().await;
    let invalid_cond = || FilterValue::Cond {
        cond: Box::new(Cond::new(
            Filter::Not {
                filter: Box::new(Filter::Regex {
                    field: source(FieldId::new(1).unwrap()),
                    pattern: "(".into(),
                }),
            },
            FilterValue::Int(1),
            FilterValue::Int(0),
        )),
    };

    let mut inner_queries = new_map();
    inner_queries.insert(OpSlot(0), entry(BatchOp::Read(ReadQuery::new("users"))));
    let mut binds = new_map();
    binds.insert(BindingSlot(0), invalid_cond());
    let mut queries = new_map();
    queries.insert(
        OpSlot(0),
        entry(BatchOp::Batch(SubBatchOp {
            batch: batch_with(inner_queries),
            bind: binds,
        })),
    );
    let error = execute_batch(
        &batch_with(queries),
        &resolver,
        None,
        None,
        Actor::System,
        "test",
    )
    .await
    .expect_err("invalid pattern nested in bind must be rejected at the outer preflight");
    assert!(
        error.to_string().contains("invalid regex pattern"),
        "{error}"
    );

    let mut queries = new_map();
    let read = ReadQuery::new("users").select(Select {
        items: vec![SelectItem::Function {
            name: "strings/upper".into(),
            args: vec![invalid_cond()],
            alias: OutputSlot(0),
        }],
        distinct: false,
    });
    queries.insert(OpSlot(0), entry(BatchOp::Read(read)));
    let error = execute_batch(
        &batch_with(queries),
        &resolver,
        None,
        None,
        Actor::System,
        "test",
    )
    .await
    .expect_err("invalid pattern nested in select function args must be rejected preflight");
    assert!(
        error.to_string().contains("invalid regex pattern"),
        "{error}"
    );
}

#[tokio::test]
async fn rv_engine_c1a53a7a_rejects_deep_where_before_prior_insert() {
    let resolver = setup().await;
    let mut outer = new_map();
    let built_insert = {
        let mut builder = Batch::new();
        builder
            .try_insert(
                "before",
                insert("users").row(doc().set("name", "before").unwrap()),
                &interned_scope(&resolver.db).await,
            )
            .unwrap();
        builder.build()
    };
    let insert_entry = built_insert
        .queries
        .into_iter()
        .next()
        .expect("built insert entry")
        .1;
    outer.insert(OpSlot(0), insert_entry);
    outer.insert(
        OpSlot(1),
        QueryEntry {
            op: BatchOp::Batch(SubBatchOp {
                batch: batch_with({
                    let mut body = new_map();
                    body.insert(
                        OpSlot(0),
                        entry(BatchOp::Read(
                            Query::from("users")
                                .with_scope(scope())
                                .where_(Filter::Eq {
                                    field: source(FieldId::new(1).unwrap()),
                                    value: nested_cond(70),
                                })
                                .build()
                                .unwrap(),
                        )),
                    );
                    body
                }),
                bind: new_map(),
            }),
            return_result: true,
            abort_on_skip: false,
            after: vec![OpSlot(0)],
            when: None,
        },
    );
    let error = execute_batch(
        &batch_with(outer),
        &resolver,
        None,
        None,
        Actor::System,
        "test",
    )
    .await
    .expect_err("nested deep body WHERE must fail before preceding insert");
    assert!(
        error.to_string().contains("filter nesting depth exceeds"),
        "{error}"
    );
    let table = resolver.db.get_table("default", "users").await.unwrap();
    let mut stream = table.list_stream(64);
    let mut row_count = 0usize;
    while let Some(records) = stream.next().await {
        row_count += records.unwrap().len();
    }
    assert_eq!(
        row_count, 0,
        "the earlier non-empty insert must not execute if validation is preflight",
    );
}

#[test]
fn rv_engine_c1a53a7a_select_expr_depth_guard_is_iterative_surface() {
    let mut expr = SelectExpr::Literal {
        value: SelectExprValue::Int(1),
    };
    for _ in 0..70 {
        expr = SelectExpr::Add {
            left: Box::new(expr),
            right: Box::new(SelectExpr::Literal {
                value: SelectExprValue::Int(1),
            }),
        };
    }
    assert!(check_select_expr_depth(&expr).is_err());
}
