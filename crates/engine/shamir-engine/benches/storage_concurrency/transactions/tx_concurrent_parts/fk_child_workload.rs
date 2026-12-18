use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use bench_scale_tool::Harness;
use shamir_engine::db_instance::db_instance::DbInstance;
use shamir_engine::query::batch::{BatchResolver, TableResolver};
use shamir_engine::query::TableRef;
use shamir_engine::repo::{BoxRepoFactory, RepoConfig, RepoInstance};
use shamir_engine::table::{TableConfig, TableManager};
use shamir_engine::validator::schema::{
    Constraints, FieldRule, ForeignKeyRef, SchemaValidator, TypeTag,
};
use shamir_engine::validator::{ValidatorBinding, ValidatorRegistry, WriteOp};
use shamir_query_builder::batch::Batch;
use shamir_query_builder::write::{self, doc, LocalFieldDictionary};
use shamir_query_types::admin::FkAction;
use shamir_query_types::read::{FieldId, IdPath};
use shamir_types::access::Actor;
use shamir_types::core::interner::TouchInd;
use shamir_types::types::record_id::RecordId;
use smallvec::smallvec;

use crate::execute_batch;

pub(in super::super) fn run(h: &mut Harness) {
    // --- Group 9: F-46 concurrency impact — FK-child disjoint inserts -------
    //
    // Same disjoint-key/N-writer/K-row shape as Group 1, but the target
    // table has a REQUIRED foreign key, so every writer's insert runs
    // `require_footprint_if_fk_child` and gets `footprint_tokens` populated
    // — which F-46 widened `commit_tx_lockfree`'s commit-lock condition to
    // key off. Driven via `execute_batch` (not raw `insert_tx`) because the
    // FK-child hook lives in `query_runner.rs`, one layer above the table
    // API Group 1 drives directly.
    async fn make_fk_child_repo() -> (RepoInstance, LocalFieldDictionary) {
        let repo_config = RepoConfig {
            name: "default".to_string(),
            factory: BoxRepoFactory::in_memory(),
            tables: vec![
                TableConfig::new("bench_parent"),
                TableConfig::new("bench_child"),
            ],
        };
        let db = DbInstance::with_repos(vec![repo_config])
            .await
            .expect("with_repos");
        let repo = db.get_repo("default").expect("get_repo");

        // A required FK on `bench_child.parent_id` → `bench_parent.id`, same
        // shape `fk_ri_barrier_tests.rs::setup_race_test` uses. The on_delete
        // action is irrelevant here (no delete traffic in this bench) — only
        // the FK's PRESENCE matters, since `FkReverseCache::is_fk_child`
        // (which `require_footprint_if_fk_child` consults) is keyed on the
        // constraint existing, not on which action it declares.
        let registry = Arc::new(ValidatorRegistry::new());
        let mut child_table = db
            .get_table("default", "bench_child")
            .await
            .expect("get_table bench_child");
        let interner = child_table
            .interner_for_test()
            .get()
            .await
            .expect("interner");
        let k_parent_id = match interner.touch_ind("parent_id").expect("touch parent_id") {
            TouchInd::Exists(k) | TouchInd::New(k) => k,
        };
        let k_label = match interner.touch_ind("label").expect("touch label") {
            TouchInd::Exists(k) | TouchInd::New(k) => k,
        };
        // Parent field `id` must be a repository-published `FieldId` (§11),
        // so resolve it through the parent table's own interner — same way
        // the child fields above are resolved.
        let parent_table = db
            .get_table("default", "bench_parent")
            .await
            .expect("get_table bench_parent");
        let parent_interner = parent_table
            .interner_for_test()
            .get()
            .await
            .expect("interner");
        let k_parent_pk = match parent_interner.touch_ind("id").expect("touch id") {
            TouchInd::Exists(k) | TouchInd::New(k) => k,
        };
        let k_parent_name = match parent_interner.touch_ind("name").expect("touch name") {
            TouchInd::Exists(k) | TouchInd::New(k) => k,
        };
        let parent_scope = LocalFieldDictionary::from_pairs([
            ("id", FieldId::new(k_parent_pk.id()).expect("nonzero id")),
            (
                "name",
                FieldId::new(k_parent_name.id()).expect("nonzero name"),
            ),
        ])
        .expect("parent dictionary");
        let child_scope = LocalFieldDictionary::from_pairs([
            (
                "parent_id",
                FieldId::new(k_parent_id.id()).expect("nonzero parent_id"),
            ),
            ("label", FieldId::new(k_label.id()).expect("nonzero label")),
        ])
        .expect("child dictionary");
        let child_schema = SchemaValidator::new(vec![FieldRule {
            path: IdPath::new(vec![FieldId::new(k_parent_id.id()).unwrap()]).unwrap(),
            ty: TypeTag::Int,
            constraints: Constraints {
                foreign_key: Some(ForeignKeyRef::with_on_delete(
                    "bench_parent",
                    FieldId::new(k_parent_pk.id()).expect("nonzero parent pk"),
                    FkAction::Restrict,
                )),
                required: true,
                ..Default::default()
            },
            keyset_safe: false,
        }]);
        let validator_id = RecordId::from_ts(9201);
        registry
            .register(
                validator_id,
                "bench_child_fk_schema",
                Arc::new(child_schema),
            )
            .expect("register validator");
        let binding = ValidatorBinding {
            validator_id,
            ops: smallvec![WriteOp::Delete],
            priority: 1000,
        };
        child_table.set_validator_registry(Arc::clone(&registry));
        child_table
            .add_validator_binding(binding)
            .await
            .expect("add_validator_binding");

        // Seed one parent row so the FK is always satisfiable — this bench
        // measures commit-lock contention cost, not FK-violation aborts.
        let mut seed = Batch::new();
        seed.id(1);
        seed.try_insert(
            "ins_parent",
            write::insert("bench_parent")
                .row(doc().set("id", 1).unwrap().set("name", "seed").unwrap()),
            &parent_scope,
        )
        .expect("seed parent insert");
        let resolver = FkChildBenchResolver { repo: repo.clone() };
        execute_batch(&seed.build(), &resolver, None, None, Actor::System, "bench")
            .await
            .expect("seed parent row");

        (repo, child_scope)
    }

    struct FkChildBenchResolver {
        repo: RepoInstance,
    }

    #[async_trait::async_trait]
    impl TableResolver for FkChildBenchResolver {
        async fn resolve(
            &self,
            table_ref: &TableRef,
        ) -> shamir_storage::error::DbResult<TableManager> {
            self.repo.get_table(&table_ref.table).await
        }
    }

    #[async_trait::async_trait]
    impl BatchResolver for FkChildBenchResolver {
        async fn resolve_repo(
            &self,
            _repo_name: &str,
        ) -> shamir_storage::error::DbResult<shamir_engine::tx::RepoCore> {
            Ok(self.repo.core().clone())
        }
    }

    const FK_BENCH_ROWS_PER_WRITER: usize = 10;
    let fk_iter_ctr = Arc::new(AtomicU64::new(0));

    // n=1 matches Group 1's registered ladder point exactly (uncontended
    // floor). n=2/4/8 are ADDITIONAL points specific to this group — added
    // deliberately (unlike Group 1's collapsed-to-n=1 ladder) because F-46's
    // concurrency-impact question is precisely about what happens as N
    // grows once every writer takes the SAME `commit_lock`.
    for &n in &[1usize, 2, 4, 8] {
        let fk_iter_ctr = Arc::clone(&fk_iter_ctr);
        h.bench_batched_async(
            &format!("fk_child_disjoint_inserts/n_{n}"),
            move || {
                let iter_i = fk_iter_ctr.fetch_add(1, Ordering::Relaxed);
                async move {
                    let (repo, child_scope) = make_fk_child_repo().await;
                    (repo, iter_i, child_scope)
                }
            },
            move |(repo, iter_i, child_scope)| async move {
                let mut handles = Vec::with_capacity(n);
                for w in 0..n {
                    let resolver = FkChildBenchResolver { repo: repo.clone() };
                    let child_scope = child_scope.clone();
                    let base = (iter_i as usize * n + w) * FK_BENCH_ROWS_PER_WRITER;
                    handles.push(tokio::spawn(async move {
                        let mut b = Batch::new();
                        b.id(iter_i * n as u64 + w as u64 + 1);
                        for i in 0..FK_BENCH_ROWS_PER_WRITER {
                            b.try_insert(
                                format!("ins_{i}"),
                                write::insert("bench_child").row(
                                    doc()
                                        .set("parent_id", 1)
                                        .unwrap()
                                        .set("label", format!("v_{}_{}", base, i))
                                        .unwrap(),
                                ),
                                &child_scope,
                            )
                            .expect("child insert lowers through child scope");
                        }
                        let out = execute_batch(
                            &b.build(),
                            &resolver,
                            None,
                            None,
                            Actor::System,
                            "bench",
                        )
                        .await
                        .unwrap();
                        std::hint::black_box(out);
                    }));
                }
                for hd in handles {
                    hd.await.unwrap();
                }
            },
        );
    }
}
