//! Read-only repo-wide walks (FK reverse-cache scan, shutdown flush) must
//! survive a table rename that ends "in doubt": the source name stays listed
//! by `list_table_names()` but is fenced (`get_table` returns `Conflict`),
//! so walkers resolve through the unfenced accessors instead.

use std::rc::Rc;
use std::sync::Arc;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::{DictError, FieldResolver};
use shamir_query_builder::filter;
use shamir_query_builder::write;
use shamir_query_builder::write::doc;
use shamir_query_builder::write::UpdateReturnMode;
use shamir_query_types::admin::FkAction;
use shamir_query_types::read::{FieldId, IdPath, OpSlot, ScopeTable};
use shamir_storage::error::{DbError, DbResult};
use shamir_storage::storage_in_memory::InMemoryRepo;
use shamir_types::access::Actor;
use shamir_types::types::record_id::RecordId;
use smallvec::smallvec;

use crate::db_instance::db_instance::DbInstance;
use crate::query::batch::build_reverse_fk_entries;
use crate::query::batch::execute_batch_unchecked as execute_batch;
use crate::query::batch::BatchError;
use crate::query::batch::{BatchResolver, TableResolver};
use crate::query::TableRef;
use crate::repo::repo_types::BoxRepoFactory;
use crate::repo::{BoxRepo, RenamePersistOutcome, RepoConfig, RepoInstance};
use crate::table::{TableConfig, TableManager};
use crate::validator::schema::constraints::Constraints;
use crate::validator::schema::field_rule::FieldRule;
use crate::validator::schema::foreign_key::ForeignKeyRef;
use crate::validator::schema::schema_validator::SchemaValidator;
use crate::validator::schema::type_tag::TypeTag;
use crate::validator::{ValidatorBinding, ValidatorRegistry, WriteOp};

/// Resolver over a real `DbInstance` that mirrors `DbTableResolver`: the
/// fenced `resolve` for ordinary reads, plus an explicit `resolve_unfenced`
/// override for the read-only declaration walks (same validator-registry
/// injection on both paths).
struct WalkResolver {
    db: DbInstance,
    repo: String,
    registry: Arc<ValidatorRegistry>,
}

#[async_trait::async_trait]
impl TableResolver for WalkResolver {
    async fn resolve(&self, table_ref: &TableRef) -> DbResult<TableManager> {
        let mut table = self.db.get_table(&self.repo, &table_ref.table).await?;
        table.set_validator_registry(Arc::clone(&self.registry));
        Ok(table)
    }

    async fn resolve_unfenced(&self, table_ref: &TableRef) -> DbResult<TableManager> {
        let mut table = self
            .db
            .get_table_unfenced(&self.repo, &table_ref.table)
            .await?;
        table.set_validator_registry(Arc::clone(&self.registry));
        Ok(table)
    }
}

#[async_trait::async_trait]
impl BatchResolver for WalkResolver {
    async fn resolve_repo(&self, _repo_name: &str) -> DbResult<crate::tx::RepoCore> {
        self.db
            .get_repo(&self.repo)
            .map(|repo| repo.core.clone())
            .ok_or_else(|| DbError::NotFound(format!("repo '{}' not found", self.repo)))
    }
}

/// Owned dictionary scope for the scope-aware FK1 builder/filter API:
/// snapshots the given spellings' ids from a table's interner. The scope
/// itself is **lookup only** — it never interns.
struct InternerScope(Vec<(String, u64)>);

impl FieldResolver for InternerScope {
    fn field(&self, name: &str) -> Result<shamir_query_types::read::FieldId, DictError> {
        self.0
            .iter()
            .find(|(spelling, _)| spelling == name)
            .and_then(|(_, id)| shamir_query_types::read::FieldId::new(*id))
            .ok_or_else(|| DictError::UnknownField(name.to_owned()))
    }
}

/// Local test setup: eagerly register the field spellings a test will spell
/// in builders/filters in the table's interner, then snapshot their ids into
/// a lookup-only [`InternerScope`]. (In production the seed rows intern these
/// spellings; the fixture interns them up front so the scope can resolve
/// them before any write lands.)
async fn registered_scope(table: &TableManager, names: &[&str]) -> Rc<InternerScope> {
    let interner = table.interner().get().await.unwrap();
    for name in names {
        interner.touch_ind(name).unwrap();
    }
    Rc::new(InternerScope(
        names
            .iter()
            .map(|n| (n.to_string(), interner.get_ind(n).unwrap().id()))
            .collect(),
    ))
}

/// Parent + child with a bound FK (`child.parent_id -> parent.id`), one
/// seeded parent row and one referencing child row. The child table is the
/// rename target: fencing it must not break parent writes whose FK
/// reverse-cache walk has to resolve the fenced child name.
///
/// Returns the parent-table scope so tests can lower their parent filters
/// through the same dictionary the fixture used.
async fn fixture() -> (WalkResolver, RepoInstance, Rc<InternerScope>, ScopeTable) {
    fixture_with_action(FkAction::NoAction).await
}

/// Wire scope for the batch request: the repo's live dictionary-incarnation
/// fence, built through the public admission path (without it every batch is
/// refused with `unknown_repo_scope`).
async fn repo_scope(repo: &RepoInstance) -> ScopeTable {
    let permit = repo.write_domain().admit().await.unwrap();
    let fence = repo.dictionary_incarnation_admitted(&permit).await.unwrap();
    ScopeTable {
        // ops spell plain table names, so the wire repo is the
        // TableRef default ("main"), not the fixture's local repo name.
        repo: "main".to_string(),
        incarnation: fence.incarnation.to_vec(),
    }
}

async fn fixture_with_action(
    action: FkAction,
) -> (WalkResolver, RepoInstance, Rc<InternerScope>, ScopeTable) {
    let repo_config = RepoConfig {
        name: "default".to_string(),
        factory: BoxRepoFactory::in_memory(),
        tables: vec![TableConfig::new("parent"), TableConfig::new("child")],
    };
    let db = DbInstance::with_repos(vec![repo_config]).await.unwrap();
    let repo = db.get_repo("default").unwrap();
    let wire_scope = repo_scope(&repo).await;

    let registry = Arc::new(ValidatorRegistry::new());
    let mut child_table = db.get_table("default", "child").await.unwrap();
    let interner = child_table.interner().get().await.unwrap();
    interner.touch_ind("parent_id").unwrap();
    let k_parent_id = interner.get_ind("parent_id").unwrap().id();
    let parent_table = db.get_table("default", "parent").await.unwrap();
    let parent_interner = parent_table.interner().get().await.unwrap();
    parent_interner.touch_ind("id").unwrap();
    let k_ref_field = FieldId::new(parent_interner.get_ind("id").unwrap().id()).unwrap();
    let child_schema = SchemaValidator::new(vec![FieldRule {
        path: IdPath::new(vec![FieldId::new(k_parent_id).unwrap()]).unwrap(),
        ty: TypeTag::Int,
        constraints: Constraints {
            foreign_key: Some(ForeignKeyRef::with_on_delete("parent", k_ref_field, action)),
            required: true,
            ..Default::default()
        },
        keyset_safe: false,
    }]);
    let validator_id = RecordId::from_ts(9501);
    registry
        .register(validator_id, "walk_child_fk_schema", Arc::new(child_schema))
        .unwrap();
    // Binding ops are irrelevant for `collect_fk_refs()` — it reads FK
    // metadata from the validator regardless (same reasoning as
    // fk_restrict_tests.rs).
    let binding = ValidatorBinding {
        validator_id,
        ops: smallvec![WriteOp::Delete],
        priority: 1000,
    };
    child_table.set_validator_registry(Arc::clone(&registry));
    child_table.add_validator_binding(binding).await.unwrap();

    // Scope-aware FK1 builder API: register the builder spellings in each
    // table's interner and snapshot lookup-only scopes before lowering any
    // doc/filter.
    let parent_scope = registered_scope(&parent_table, &["id", "name"]).await;
    let child_scope = registered_scope(&child_table, &["parent_id", "label"]).await;

    let resolver = WalkResolver {
        db,
        repo: "default".to_string(),
        registry,
    };

    let mut b = Batch::new();
    b.id(1);
    b.scopes([wire_scope.clone()]);
    let ins_parent = b.insert(
        "ins_parent",
        write::insert("parent")
            .row(doc().set("id", 1).unwrap().set("name", "P1").unwrap())
            .build(parent_scope.as_ref())
            .unwrap(),
    );
    let resp = execute_batch(&b.build(), &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
    assert_eq!(
        resp.results
            .get(&OpSlot(ins_parent.slot()))
            .unwrap()
            .records
            .len(),
        1
    );

    let mut b = Batch::new();
    b.id(2);
    b.scopes([wire_scope.clone()]);
    let ins_child = b.insert(
        "ins_child",
        write::insert("child")
            .row(
                doc()
                    .set("parent_id", 1)
                    .unwrap()
                    .set("label", "c1")
                    .unwrap(),
            )
            .build(child_scope.as_ref())
            .unwrap(),
    );
    let resp = execute_batch(&b.build(), &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
    assert_eq!(
        resp.results
            .get(&OpSlot(ins_child.slot()))
            .unwrap()
            .records
            .len(),
        1
    );

    (resolver, repo, Rc::clone(&parent_scope), wire_scope)
}

/// Force the CHILD rename into the in-doubt (fenced) state using the same
/// `rename_table_stores_with(InDoubt)` pattern as `freeze_tests.rs`.
async fn fence_child_rename_in_doubt(repo: &RepoInstance) {
    assert!(matches!(
        repo.rename_table_stores_with("child", "child2", |_| async {
            RenamePersistOutcome::InDoubt(DbError::Storage("uncertain".into()))
        })
        .await,
        Err(DbError::Conflict(_))
    ));
    assert!(repo.has_rename_in_doubt());
    assert!(repo.check_table_rename_fence("child").is_err());
    assert!(matches!(
        repo.get_table("child").await,
        Err(DbError::Conflict(_))
    ));
}

#[tokio::test]
async fn parent_fk_update_still_works_while_rename_in_doubt() {
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        let (resolver, repo, parent_scope, wire_scope) = fixture().await;
        fence_child_rename_in_doubt(&repo).await;

        // A parent update rebuilds the cold reverse-FK cache, whose repo-wide
        // walk must resolve the fenced child name.
        let mut b = Batch::new();
        b.id(3);
        b.scopes([wire_scope.clone()]);
        let upd_parent = b
            .try_update(
                "upd_parent",
                write::update("parent")
                    .where_(filter::eq(parent_scope.as_ref(), "id", 1).expect("field resolved"))
                    .set(doc().set("name", "P1-updated").unwrap())
                    .returning(UpdateReturnMode::All)
                    .scoped(Rc::clone(&parent_scope) as Rc<dyn FieldResolver>),
            )
            .unwrap();
        let resp = execute_batch(&b.build(), &resolver, None, None, Actor::System, "test")
            .await
            .unwrap();
        assert_eq!(
            resp.results
                .get(&OpSlot(upd_parent.slot()))
                .unwrap()
                .records
                .len(),
            1
        );

        // Child FK bookkeeping still resolves: the read-only walk succeeds
        // and still discovers the child as a dependent of `parent`.
        let entries = build_reverse_fk_entries(&resolver, "default")
            .await
            .unwrap();
        assert!(entries.iter().any(|tagged| {
            tagged.parent_table == "parent" && tagged.entry.child_table == "child"
        }));
    })
    .await
    .expect("test timed out");
}

#[tokio::test]
async fn parent_fk_delete_still_works_while_rename_in_doubt() {
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        let (resolver, repo, parent_scope, wire_scope) = fixture().await;
        fence_child_rename_in_doubt(&repo).await;

        // Parent delete triggers restrict/action discovery, whose repo-wide
        // reverse-cache walk must resolve the fenced child name. The FK is
        // NoAction, so the delete itself is allowed to proceed.
        let mut b = Batch::new();
        b.id(3);
        b.scopes([wire_scope.clone()]);
        let del_parent = b
            .try_delete(
                "del_parent",
                write::delete("parent")
                    .where_(filter::eq(parent_scope.as_ref(), "id", 1).expect("field resolved"))
                    .returning(),
            )
            .unwrap();
        let resp = execute_batch(&b.build(), &resolver, None, None, Actor::System, "test")
            .await
            .unwrap();
        assert_eq!(
            resp.results
                .get(&OpSlot(del_parent.slot()))
                .unwrap()
                .records
                .len(),
            1
        );

        let entries = build_reverse_fk_entries(&resolver, "default")
            .await
            .unwrap();
        assert!(entries.iter().any(|tagged| {
            tagged.parent_table == "parent" && tagged.entry.child_table == "child"
        }));
    })
    .await
    .expect("test timed out");
}

#[tokio::test]
async fn fenced_child_restrict_parent_delete_fails_conflict() {
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        let (resolver, _repo, parent_scope, wire_scope) =
            fixture_with_action(FkAction::Restrict).await;
        fence_child_rename_in_doubt(&_repo).await;

        // Fail closed: the RESTRICT gate resolves the fenced child through the
        // fenced accessor, so the parent delete surfaces the fence error
        // instead of silently skipping the child.
        let mut b = Batch::new();
        b.id(3);
        b.scopes([wire_scope.clone()]);
        b.try_delete(
            "del_parent",
            write::delete("parent")
                .where_(filter::eq(parent_scope.as_ref(), "id", 1).expect("field resolved"))
                .returning(),
        )
        .unwrap();
        let resp = execute_batch(&b.build(), &resolver, None, None, Actor::System, "test").await;
        assert!(matches!(
            resp,
            Err(BatchError::QueryError { code: Some(code), message, .. })
                if code == "fk_restrict" && message.contains("rename in doubt")
        ));
    })
    .await
    .expect("test timed out");
}

#[tokio::test]
async fn fenced_child_cascade_parent_delete_fails_conflict() {
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        let (resolver, _repo, parent_scope, wire_scope) =
            fixture_with_action(FkAction::Cascade).await;
        fence_child_rename_in_doubt(&_repo).await;

        // Fail closed: the CASCADE action planner resolves the fenced child
        // through the fenced accessor, so the parent delete surfaces the
        // fence error instead of silently skipping the child.
        let mut b = Batch::new();
        b.id(3);
        b.scopes([wire_scope.clone()]);
        b.try_delete(
            "del_parent",
            write::delete("parent")
                .where_(filter::eq(parent_scope.as_ref(), "id", 1).expect("field resolved"))
                .returning(),
        )
        .unwrap();
        let resp = execute_batch(&b.build(), &resolver, None, None, Actor::System, "test").await;
        assert!(matches!(
            resp,
            Err(BatchError::QueryError { code: Some(code), message, .. })
                if code == "fk_actions" && message.contains("rename in doubt")
        ));
    })
    .await
    .expect("test timed out");
}

#[tokio::test]
async fn shutdown_flush_does_not_error_while_rename_in_doubt() {
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        // Same fixture shape as freeze_tests.rs: a bare RepoInstance whose
        // `flush_buffers` (shutdown flush) walks every listed table name.
        let repo = RepoInstance::new(
            "walk_flush_test".into(),
            BoxRepo::InMemory(Arc::new(InMemoryRepo::new())),
            vec![TableConfig::new("a")],
        );
        let _source = repo.get_table("a").await.unwrap();

        assert!(matches!(
            repo.rename_table_stores_with("a", "b", |_| async {
                RenamePersistOutcome::InDoubt(DbError::Storage("uncertain".into()))
            })
            .await,
            Err(DbError::Conflict(_))
        ));
        assert!(repo.has_rename_in_doubt());
        assert!(repo.check_table_rename_fence("a").is_err());

        // Shutdown flush only reads/flushes a stable frozen source, so it
        // must not fail on a fenced in-doubt name.
        repo.flush_buffers().await.unwrap();
    })
    .await
    .expect("test timed out");
}
