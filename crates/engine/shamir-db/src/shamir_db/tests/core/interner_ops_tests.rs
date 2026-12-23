//! Round-trip tests for the `interner.dump` / `interner.touch` wire ops
//! (Stage 5d). Ops are built via the query-builder and executed through
//! the real pipeline (msgpack → BatchOp → admin executor).

use shamir_collections::TFxMap;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_builder::dict::LocalFieldDictionary;
use shamir_query_builder::doc;
use shamir_query_builder::query::Query;
use shamir_query_builder::write::insert;
use shamir_query_types::admin::types::{DictionaryDumpReceipt, DictionaryReceipt};
use shamir_query_types::read::receipts::TypedReplyDto;
use shamir_query_types::read::{FieldId, OpSlot, QueryRecord, ScopeTable};
use shamir_storage::types::Repo;
use shamir_types::access::{Actor, ResourceMeta, ResourcePath};
use shamir_types::core::interner::InternerQuota;

use crate::engine::repo::repo_types::BoxRepoFactory;
use crate::engine::repo::RepoConfig;
use crate::engine::table::TableConfig;
use crate::query::batch::BatchError;
use crate::shamir_db::dict_scope::field_scope;
use crate::ShamirDb;

async fn setup_shamir() -> ShamirDb {
    let shamir = ShamirDb::init_memory().await.unwrap();
    let db = shamir.create_db("testdb").await.expect("create_db");
    let repo_config =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("users"));
    db.add_repo(repo_config).await.unwrap();
    shamir
}

/// Like [`setup_shamir`], but registers the repo through `ShamirDb::add_repo`
/// so its Store catalogue row (and therefore its ACL meta) exists.
async fn setup_catalogued_shamir() -> ShamirDb {
    let shamir = ShamirDb::init_memory().await.unwrap();
    shamir.create_db("testdb").await.expect("create_db");
    shamir
        .add_repo(
            "testdb",
            RepoConfig::new("main", BoxRepoFactory::in_memory())
                .add_table(TableConfig::new("users")),
        )
        .await
        .unwrap();
    shamir
}

async fn setup_shamir_with_quota(quota: InternerQuota) -> ShamirDb {
    let shamir = ShamirDb::init_memory().await.unwrap();
    let db = shamir.create_db("testdb").await.expect("create_db");
    let instance = shamir_engine::repo::RepoInstance::from_factory_with_interner_quota_for_test(
        "main".to_string(),
        BoxRepoFactory::in_memory(),
        Vec::new(),
        quota,
    )
    .await
    .unwrap();
    let permit = instance.write_domain().admit().await.unwrap();
    db.publish_repo_admitted(instance, &permit).unwrap();
    drop(permit);
    shamir
}

/// Run a single admin op through the real pipeline, returning its typed
/// dictionary receipt (reply record 21).
async fn run_one(
    shamir: &ShamirDb,
    op: impl shamir_query_builder::batch::IntoBatchOp,
) -> DictionaryReceipt {
    let mut b = Batch::new();
    b.id(1);
    b.op("r", op);
    let req = b.try_build().expect("batch request encoding");
    let resp = shamir.execute("testdb", &req).await.unwrap();
    let QueryRecord::TypedReply(reply) = &resp.results[&OpSlot(0)].records[0] else {
        panic!("expected a typed reply record");
    };
    match reply.as_ref() {
        TypedReplyDto::DictionaryReceipt(receipt) => receipt.clone(),
        other => panic!("expected DictionaryReceipt, got {other:?}"),
    }
}

#[tokio::test]
async fn registration_rejects_bad_names_and_limits_before_allocation() {
    for rejected in ["", "*", "bad\0name"] {
        let shamir = setup_shamir().await;
        let mut batch = Batch::new();
        batch.id(1);
        batch.op("touch", ddl::interner_touch(["prefix", rejected]));
        let request = batch.try_build().unwrap();
        let error = shamir.execute("testdb", &request).await.unwrap_err();
        assert!(error.to_string().contains("interner registration rejected"));
        let manager = shamir
            .get_db("testdb")
            .and_then(|db| db.get_repo("main"))
            .unwrap()
            .repo_interner()
            .await
            .unwrap();
        let interner = manager.get().await.unwrap();
        assert_eq!(interner.len(), 0);
        assert_eq!(interner.generation(), 0);
    }

    let shamir = setup_shamir().await;
    let oversized = "x".repeat(257);
    let mut batch = Batch::new();
    batch.id(1);
    batch.op("touch", ddl::interner_touch(["prefix", oversized.as_str()]));
    let request = batch.try_build().unwrap();
    let error = shamir.execute("testdb", &request).await.unwrap_err();
    assert!(error.to_string().contains("interner registration rejected"));
    let repo = shamir
        .get_db("testdb")
        .and_then(|db| db.get_repo("main"))
        .unwrap();
    let manager = repo.repo_interner().await.unwrap();
    let interner = manager.get().await.unwrap();
    assert_eq!(interner.len(), 0);
    assert_eq!(interner.generation(), 0);

    let shamir = setup_shamir().await;
    let names: Vec<String> = (0..257).map(|n| format!("field-{n}")).collect();
    let mut batch = Batch::new();
    batch.id(1);
    batch.op(
        "touch",
        ddl::interner_touch(names.iter().map(String::as_str)),
    );
    let request = batch.try_build().unwrap();
    let error = shamir.execute("testdb", &request).await.unwrap_err();
    assert!(error.to_string().contains("interner registration rejected"));
    let repo = shamir
        .get_db("testdb")
        .and_then(|db| db.get_repo("main"))
        .unwrap();
    let manager = repo.repo_interner().await.unwrap();
    let interner = manager.get().await.unwrap();
    assert_eq!(interner.len(), 0);
    assert_eq!(interner.generation(), 0);
}

#[tokio::test]
async fn registration_rejects_aggregate_bytes_before_allocation() {
    let shamir = setup_shamir().await;
    let names: Vec<String> = (0..241)
        .map(|n| format!("{n:03}{}", "x".repeat(253)))
        .collect();
    let mut batch = Batch::new();
    batch.id(1);
    batch.op(
        "touch",
        ddl::interner_touch(names.iter().map(String::as_str)),
    );
    let request = batch.try_build().unwrap();
    let error = shamir.execute("testdb", &request).await.unwrap_err();
    match error {
        crate::query::batch::BatchError::QueryError { message, .. } => {
            assert_eq!(message, "interner registration rejected");
        }
        other => panic!("expected a query error, got {other:?}"),
    }

    let repo = shamir
        .get_db("testdb")
        .and_then(|db| db.get_repo("main"))
        .unwrap();
    let manager = repo.repo_interner().await.unwrap();
    let interner = manager.get().await.unwrap();
    assert_eq!(interner.len(), 0);
    assert_eq!(interner.generation(), 0);
}

#[tokio::test]
async fn repo_registration_limits_are_load_bearing() {
    let shamir = setup_shamir_with_quota(InternerQuota {
        max_names: u64::MAX,
        max_bytes: 60 * 1024,
    })
    .await;
    let byte_names: Vec<String> = (0..256)
        .map(|n| format!("{n:03}{}", "x".repeat(253)))
        .collect();
    // The per-request byte cap admits 240 names × 256 bytes = 61440
    // exactly (the cap is 61440); the explicit 60 KiB repo quota then
    // refuses the remaining 16 names through the repo-quota branch.
    let mut batch = Batch::new();
    batch.id(1);
    batch.op(
        "touch",
        ddl::interner_touch(byte_names[..240].iter().map(String::as_str)),
    );
    let request = batch.try_build().unwrap();
    shamir.execute("testdb", &request).await.unwrap();
    let mut batch = Batch::new();
    batch.id(2);
    batch.op(
        "touch",
        ddl::interner_touch(byte_names[240..].iter().map(String::as_str)),
    );
    let request = batch.try_build().unwrap();
    let error = shamir.execute("testdb", &request).await.unwrap_err();
    assert!(error.to_string().contains("interner_quota_exceeded"));
    let repo = shamir
        .get_db("testdb")
        .and_then(|db| db.get_repo("main"))
        .unwrap();
    let manager = repo.repo_interner().await.unwrap();
    let interner = manager.get().await.unwrap();
    assert_eq!(interner.quota_usage().1, 60 * 1024);

    // The interner itself clamps `max_names` to 1_000_000, so the count
    // clamp must be driven by an explicit repo quota.
    let names: Vec<String> = (0..1_025).map(|n| format!("n{n}")).collect();
    let count_shamir = setup_shamir_with_quota(InternerQuota {
        max_names: 1_024,
        max_bytes: u64::MAX,
    })
    .await;
    let repo = count_shamir
        .get_db("testdb")
        .and_then(|db| db.get_repo("main"))
        .unwrap();
    let manager = repo.repo_interner().await.unwrap();
    let interner = manager.get().await.unwrap();
    for name in names.iter().take(1_024) {
        interner.touch_ind(name).unwrap();
    }
    assert!(interner.touch_ind(&names[1_024]).is_err());
    assert_eq!(interner.len(), 1_024);
}

#[tokio::test]
async fn ordinary_response_never_contains_dictionary_entries() {
    let shamir = setup_catalogued_shamir().await;
    shamir
        .set_resource_meta(
            &crate::access::ResourcePath::database("testdb"),
            &crate::access::ResourceMeta::open(),
        )
        .await
        .unwrap();
    let denied_meta = crate::access::ResourceMeta {
        owner: crate::access::Actor::User(1),
        group: None,
        mode: 0o700,
    };
    shamir
        .set_resource_meta(
            &crate::access::ResourcePath::store("testdb", "main"),
            &denied_meta,
        )
        .await
        .unwrap();
    let mut request = shamir_query_builder::batch::Batch::new();
    request.id(0);
    let mut request = request.try_build().expect("batch request encoding");
    request.interner_epochs.insert("main".into(), 0);

    let response = shamir
        .execute_as(crate::access::Actor::User(99), "testdb", &request)
        .await
        .expect("denied ambient repositories are skipped");
    assert!(response.interner_delta.is_empty());
}

#[tokio::test]
async fn ordinary_response_stays_dictionary_free_with_store_read() {
    let shamir = setup_catalogued_shamir().await;
    shamir
        .set_resource_meta(
            &crate::access::ResourcePath::database("testdb"),
            &crate::access::ResourceMeta::open(),
        )
        .await
        .unwrap();
    shamir
        .set_resource_meta(
            &crate::access::ResourcePath::store("testdb", "main"),
            &crate::access::ResourceMeta::open(),
        )
        .await
        .unwrap();
    let mut batch = shamir_query_builder::batch::Batch::new();
    batch.id(0);
    let mut request = batch.try_build().expect("batch request encoding");
    request.interner_epochs.insert("main".into(), 0);
    let response = shamir
        .execute_as(crate::access::Actor::User(99), "testdb", &request)
        .await
        .unwrap();
    assert!(response.interner_delta.is_empty());
}

#[tokio::test]
async fn rv_types_2eb39dfd_touch_quota_persists_prefix_without_rejected_id() {
    let shamir = setup_shamir_with_quota(InternerQuota {
        max_names: 1,
        max_bytes: 1024,
    })
    .await;
    let repo = shamir
        .get_db("testdb")
        .and_then(|db| db.get_repo("main"))
        .expect("repo exists");
    let backing = repo.seed_backing_repo();
    let interner_store = backing
        .store_get("__interner__")
        .await
        .expect("interner store");

    let mut batch = Batch::new();
    batch.id(1);
    batch.op(
        "touch",
        ddl::interner_touch(["accepted_prefix", "rejected_suffix"]),
    );
    let request = batch.try_build().expect("batch request encoding");
    let error = shamir
        .execute("testdb", &request)
        .await
        .expect_err("touch must reject the over-quota suffix");
    assert!(
        error.to_string().contains("interner_quota_exceeded"),
        "{error:?}"
    );

    // Hydrating through a second manager exercises the persisted dictionary.
    let reopened = shamir_engine::table::InternerManager::new(interner_store);
    let interner = reopened.get().await.expect("reopen dictionary");
    assert!(interner.get_ind("accepted_prefix").is_some());
    assert!(interner.get_ind("rejected_suffix").is_none());
    assert_eq!(interner.generation(), 1, "rejected suffix consumes no id");
}

#[tokio::test]
async fn touch_assigns_distinct_ids_and_42_is_not_id_42() {
    let shamir = setup_shamir().await;

    let DictionaryReceipt::Touch(t) =
        run_one(&shamir, ddl::interner_touch(["age", "name", "42"])).await
    else {
        panic!("expected a touch receipt");
    };
    assert_eq!(t.ids.len(), 3, "expected 3 ids, got {:?}", t.ids);

    let ids: Vec<u64> = t.ids.clone();
    let mut sorted = ids.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(
        sorted.len(),
        3,
        "ids must be 3 distinct values, got {ids:?}"
    );

    let DictionaryReceipt::Dump(d) = run_one(&shamir, ddl::interner_dump()).await else {
        panic!("expected a dump receipt");
    };
    let by_name: TFxMap<String, u64> = d
        .entries
        .iter()
        .map(|(id, name)| (name.clone(), *id))
        .collect();

    assert_eq!(t.ids[0], by_name["age"], "ids must be in request order");
    assert_eq!(t.ids[1], by_name["name"], "ids must be in request order");
    assert_eq!(t.ids[2], by_name["42"], "ids must be in request order");

    // §9.4: "42" is the STRING "42", not raw id 42.
    assert_ne!(
        by_name["42"], 42,
        "§9.4: \"42\" must intern to the interner-assigned id, not raw id 42"
    );
}

#[tokio::test]
async fn dump_returns_touched_pairs_and_epoch() {
    let shamir = setup_shamir().await;

    // Seed three names.
    let DictionaryReceipt::Touch(t) =
        run_one(&shamir, ddl::interner_touch(["age", "name", "42"])).await
    else {
        panic!("expected a touch receipt");
    };
    assert_eq!(t.ids.len(), 3, "ids must be in request order");

    let DictionaryReceipt::Dump(d) = run_one(&shamir, ddl::interner_dump()).await else {
        panic!("expected a dump receipt");
    };
    assert_eq!(d.entries.len(), 3, "dump must list all 3 entries");
    for pair in d.entries.windows(2) {
        assert!(
            pair[0].0 < pair[1].0,
            "entries must be strictly ascending by id"
        );
    }
    let by_id: TFxMap<u64, String> = d
        .entries
        .iter()
        .map(|(id, name)| (*id, name.clone()))
        .collect();
    for (i, name) in ["age", "name", "42"].into_iter().enumerate() {
        let id = t.ids[i];
        assert_eq!(
            by_id.get(&id).map(String::as_str),
            Some(name),
            "dump must contain id {id} → {name}"
        );
    }

    // watermark == the max id present (3 here — ids are 1-based and dense).
    assert_eq!(
        d.watermark, 3,
        "watermark must be the max id present, got {}",
        d.watermark
    );

    let repo = shamir
        .get_db("testdb")
        .and_then(|db| db.get_repo("main"))
        .unwrap();
    let permit = repo.write_domain().admit().await.unwrap();
    let fence = repo.dictionary_incarnation_admitted(&permit).await.unwrap();
    assert_eq!(
        d.incarnation, fence.incarnation,
        "dump must carry the admitted incarnation"
    );
}

#[tokio::test]
async fn retouch_is_idempotent() {
    let shamir = setup_shamir().await;

    let DictionaryReceipt::Touch(t1) =
        run_one(&shamir, ddl::interner_touch(["age", "name", "42"])).await
    else {
        panic!("expected a touch receipt");
    };
    let id_age_first = t1.ids[0];

    // Re-touch only "age" — must return the SAME id.
    let DictionaryReceipt::Touch(t2) = run_one(&shamir, ddl::interner_touch(["age"])).await else {
        panic!("expected a touch receipt");
    };

    assert_eq!(
        t2.ids,
        vec![id_age_first],
        "idempotent re-touch must return the same id (exactly one id)"
    );
}

#[tokio::test]
async fn dump_since_returns_only_delta() {
    let shamir = setup_shamir().await;

    // Seed 3 names → watermark 3.
    let DictionaryReceipt::Touch(_) =
        run_one(&shamir, ddl::interner_touch(["age", "name", "42"])).await
    else {
        panic!("expected a touch receipt");
    };
    let DictionaryReceipt::Dump(d1) = run_one(&shamir, ddl::interner_dump()).await else {
        panic!("expected a dump receipt");
    };
    assert_eq!(d1.watermark, 3);
    assert_eq!(d1.entries.len(), 3);
    let prev = d1.watermark;

    // Add one more → watermark 4.
    let DictionaryReceipt::Touch(_) = run_one(&shamir, ddl::interner_touch(["city"])).await else {
        panic!("expected a touch receipt");
    };

    // Delta dump since the previous watermark must list ONLY "city".
    let DictionaryReceipt::Dump(d) = run_one(&shamir, ddl::interner_dump().since(prev)).await
    else {
        panic!("expected a dump receipt");
    };
    assert_eq!(
        d.entries.len(),
        1,
        "delta dump must list only the new entry"
    );
    let (id, name) = &d.entries[0];
    assert_eq!(name, "city");
    assert_eq!(*id, 4, "delta entry must be id 4");
    // The high-water watermark advanced to 4.
    assert_eq!(d.watermark, 4);
}

#[tokio::test]
async fn dump_on_empty_repo_returns_empty_entries_and_epoch_zero() {
    let shamir = setup_shamir().await;

    let DictionaryReceipt::Dump(d) = run_one(&shamir, ddl::interner_dump()).await else {
        panic!("expected a dump receipt");
    };
    assert!(d.entries.is_empty(), "fresh repo dump must have no entries");
    assert_eq!(d.watermark, 0, "fresh repo epoch is 0");
}

// ── a caller who was given one table, not the repository ────────────────────

const TABLE_USER: Actor = Actor::User(7);

/// `users` (field `name`) and `secret` (field `ssn`) in one repository the
/// table user may only traverse; `users` gives others `others`.
async fn setup_table_user(others: u16) -> ShamirDb {
    let shamir = ShamirDb::init_memory().await.unwrap();
    shamir.create_db("testdb").await.expect("create_db");
    shamir
        .add_repo(
            "testdb",
            RepoConfig::new("main", BoxRepoFactory::in_memory())
                .add_table(TableConfig::new("users"))
                .add_table(TableConfig::new("secret")),
        )
        .await
        .unwrap();
    let scope = field_scope(&shamir, "testdb", "main", &["name", "ssn"]).await;
    let mut seed = Batch::new();
    seed.id(1);
    seed.insert(
        "users",
        insert("users")
            .row(doc! { "name" => "a" })
            .build(scope.resolver.as_ref())
            .expect("insert"),
    );
    seed.insert(
        "secret",
        insert("secret")
            .row(doc! { "ssn" => "1" })
            .build(scope.resolver.as_ref())
            .expect("insert"),
    );
    seed.scopes([scope.scope]);
    shamir.execute("testdb", &seed.build()).await.expect("seed");
    for (path, mode) in [
        (ResourcePath::database("testdb"), 0o755),
        (ResourcePath::store("testdb", "main"), 0o711),
        (
            ResourcePath::table("testdb", "main", "users"),
            0o700 | others,
        ),
        (ResourcePath::table("testdb", "main", "secret"), 0o700),
    ] {
        let meta = ResourceMeta {
            owner: Actor::System,
            group: None,
            mode,
        };
        shamir.set_resource_meta(&path, &meta).await.expect("meta");
    }
    shamir
}

async fn run_as_table_user(
    shamir: &ShamirDb,
    op: impl shamir_query_builder::batch::IntoBatchOp,
) -> Result<DictionaryReceipt, BatchError> {
    let mut b = Batch::new();
    b.id(1);
    b.op("r", op);
    let req = b.try_build().expect("batch request encoding");
    let resp = shamir.execute_as(TABLE_USER, "testdb", &req).await?;
    let QueryRecord::TypedReply(reply) = &resp.results[&OpSlot(0)].records[0] else {
        panic!("expected a typed reply record");
    };
    match reply.as_ref() {
        TypedReplyDto::DictionaryReceipt(receipt) => Ok(receipt.clone()),
        other => panic!("expected DictionaryReceipt, got {other:?}"),
    }
}

fn dumped(receipt: DictionaryReceipt) -> DictionaryDumpReceipt {
    match receipt {
        DictionaryReceipt::Dump(dump) => dump,
        other => panic!("expected a dump, got {other:?}"),
    }
}

fn names(dump: &DictionaryDumpReceipt) -> Vec<&str> {
    dump.entries.iter().map(|(_, name)| name.as_str()).collect()
}

/// Ids are small and can be probed, so a right on one table gives the whole
/// dictionary of the repository, and no data of the other tables.
#[tokio::test]
async fn a_table_user_works_with_his_table_through_the_dump() {
    let shamir = setup_table_user(0o006).await;
    let dump = dumped(
        run_as_table_user(&shamir, ddl::interner_dump())
            .await
            .expect("dump"),
    );
    assert_eq!(names(&dump), ["name", "ssn"]);
    assert_eq!(dump.watermark, 2);

    let mut dict = LocalFieldDictionary::new();
    for (id, name) in &dump.entries {
        dict.touch(name, FieldId::new(*id).expect("nonzero id"))
            .expect("dictionary");
    }
    let mut write = Batch::new();
    write.id(1);
    write.insert(
        "w",
        insert("users")
            .row(doc! { "name" => "b" })
            .build(&dict)
            .expect("insert"),
    );
    write.scopes([ScopeTable {
        repo: "main".to_string(),
        incarnation: dump.incarnation.to_vec(),
    }]);
    shamir
        .execute_as(TABLE_USER, "testdb", &write.build())
        .await
        .expect("write his table");

    let read = |table: &str| {
        let mut batch = Batch::new();
        batch.id(1);
        batch
            .try_query("r", Query::from(table))
            .expect("unfiltered query");
        batch.build()
    };
    let rows = shamir
        .execute_as(TABLE_USER, "testdb", &read("users"))
        .await
        .expect("read his table");
    assert_eq!(rows.results[&OpSlot(0)].records.len(), 2);
    let closed = shamir
        .execute_as(TABLE_USER, "testdb", &read("secret"))
        .await;
    assert_eq!(
        closed.expect_err("closed table").code(),
        Some("unknown_table")
    );

    shamir
        .set_resource_meta(
            &ResourcePath::table("testdb", "main", "users"),
            &ResourceMeta {
                owner: Actor::System,
                group: None,
                mode: 0o704,
            },
        )
        .await
        .expect("meta");
    let refused = run_as_table_user(&shamir, ddl::interner_touch(["nick"])).await;
    assert_eq!(
        refused.expect_err("a reader registers nothing").code(),
        Some("access_denied")
    );
}

#[tokio::test]
async fn a_table_writer_gets_the_dictionary_and_registers_names() {
    let shamir = setup_table_user(0o002).await;
    let dump = dumped(
        run_as_table_user(&shamir, ddl::interner_dump())
            .await
            .expect("dump"),
    );
    assert_eq!(names(&dump), ["name", "ssn"]);

    let DictionaryReceipt::Touch(touch) =
        run_as_table_user(&shamir, ddl::interner_touch(["name", "nick"]))
            .await
            .expect("touch")
    else {
        panic!("expected a touch reply");
    };
    assert_eq!(touch.ids.len(), 2);
}

#[tokio::test]
async fn a_caller_without_any_table_learns_and_registers_nothing() {
    let shamir = setup_table_user(0).await;
    let dump = run_as_table_user(&shamir, ddl::interner_dump()).await;
    assert_eq!(dump.expect_err("dump").code(), Some("access_denied"));
    let touch = run_as_table_user(&shamir, ddl::interner_touch(["nick"])).await;
    assert_eq!(touch.expect_err("touch").code(), Some("access_denied"));
}

/// Refusing a caller must not cost one catalogue scan for each table: a login
/// asks this for every repository.
#[tokio::test]
async fn a_refusal_reads_the_table_catalogue_once() {
    let shamir = setup_table_user(0).await;
    for i in 0..8 {
        let name = format!("closed_{i}");
        shamir
            .add_table("testdb", "main", &name, false)
            .await
            .expect("table");
        let closed = ResourceMeta {
            owner: Actor::System,
            group: None,
            mode: 0o700,
        };
        let path = ResourcePath::table("testdb", "main", name);
        shamir
            .set_resource_meta(&path, &closed)
            .await
            .expect("meta");
    }
    let store = shamir.system_store();
    store.reset_table_catalogue_reads();
    let refused = shamir
        .authorize_dictionary_read(&TABLE_USER, "testdb", "main")
        .await;
    assert!(refused.is_err());
    assert_eq!(store.table_catalogue_read_count(), 1);
}

/// `w` on a table registers names where the repository grants `r` but no `w`.
#[tokio::test]
async fn a_table_writer_registers_names_in_a_repository_it_may_only_read() {
    let shamir = setup_table_user(0o006).await;
    shamir
        .set_resource_meta(
            &ResourcePath::store("testdb", "main"),
            &ResourceMeta {
                owner: Actor::System,
                group: None,
                mode: 0o755,
            },
        )
        .await
        .expect("meta");
    let touch = run_as_table_user(&shamir, ddl::interner_touch(["nick"])).await;
    assert!(
        matches!(touch, Ok(DictionaryReceipt::Touch(_))),
        "{touch:?}"
    );
}
