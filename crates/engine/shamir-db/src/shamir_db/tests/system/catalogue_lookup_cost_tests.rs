use crate::access::{Actor, ResourceMeta, ResourcePath};
use crate::engine::function::Params;
use crate::engine::repo::{BoxRepoFactory, RepoConfig};
use crate::engine::table::TableConfig;
use crate::query::admin::GroupRef;
use crate::shamir_db::shamir_db::{ArtifactKind, FunctionSource, ShamirDb};
use crate::shamir_db::system_store::{SystemStore, SystemStoreConfig};
use crate::DbError;
use shamir_engine::function::{
    CreateFunctionOptions, FunctionMeta, Security, TierMode, Visibility,
};
use shamir_query_builder::batch::Batch;
use shamir_query_builder::Query;
use shamir_types::types::common::new_map;
use shamir_types::types::value::QueryValue;

#[tokio::test]
async fn function_invocation_reads_metadata_not_large_wasm_payload() {
    let db = ShamirDb::init_memory().await.expect("db");
    let store = db.system_store();
    let name = "large_wasm";
    let base = wat::parse_str(
        r#"(module
            (memory (export "memory") 2)
            (func (export "shamir_alloc") (param i32) (result i32) i32.const 1024)
            (data (i32.const 0) "\07")
            (func (export "shamir_call") (param i32 i32) (result i64) i64.const 1)
        )"#,
    )
    .expect("valid module");
    let target = 1024 * 1024;
    let payload_len = target - base.len() - 4;
    let mut wasm = base;
    wasm.push(0);
    encode_uleb(payload_len, &mut wasm);
    wasm.resize(target, 0);
    assert_eq!(wasm.len(), target);

    db.create_function_with_opts_as(
        name,
        FunctionSource::Wasm(&wasm),
        CreateFunctionOptions::default(),
        Actor::System,
    )
    .await
    .expect("create function");

    let before_call = store.function_catalogue_byte_count();
    db.invoke_function_as(name, Params::new(), Actor::System)
        .await
        .expect("invoke function");
    let call_bytes = store.function_catalogue_byte_count() - before_call;
    assert!(call_bytes > 0, "metadata read should be counted");
    assert!(
        call_bytes < target / 10,
        "invocation read {call_bytes} bytes"
    );

    // `caller` triggers the conservative `call` scan without invoking the module.
    let before_snapshot = store.function_catalogue_byte_count();
    db.check_function_as(
        Actor::System,
        FunctionSource::Shamir("@entry scalar caller() -> i64 { return 1; }"),
        TierMode::Auto,
    )
    .await
    .expect("check source with a callable catalogue snapshot");
    let snapshot_bytes = store.function_catalogue_byte_count() - before_snapshot;
    assert!(snapshot_bytes > 0, "snapshot read should be counted");
    assert!(
        snapshot_bytes < target / 10,
        "snapshot read {snapshot_bytes} bytes"
    );

    let before_full = store.function_catalogue_byte_count();
    let before_row = store
        .load_function(name)
        .await
        .expect("positive-control full read")
        .expect("row");
    let full_bytes = store.function_catalogue_byte_count() - before_full;
    assert!(
        full_bytes > target,
        "full read counted only {full_bytes} bytes"
    );
    let payload_before = before_row
        .get("wasm_b64")
        .and_then(QueryValue::as_str)
        .expect("stored wasm payload");

    let mut meta = ResourceMeta::open();
    meta.mode = 0o700;
    db.set_resource_meta(&ResourcePath::function(name), &meta)
        .await
        .expect("metadata-only update");
    let after_row = store
        .load_function(name)
        .await
        .expect("read updated row")
        .expect("row");
    let payload_after = after_row
        .get("wasm_b64")
        .and_then(QueryValue::as_str)
        .expect("stored wasm payload");
    assert_eq!(payload_after, payload_before);
}

#[tokio::test]
async fn function_listing_reads_no_module_bytes() {
    let db = ShamirDb::init_memory().await.expect("db");
    let store = db.system_store();
    let name = "listed_wasm";
    let base = wat::parse_str(
        r#"(module
            (memory (export "memory") 2)
            (func (export "shamir_alloc") (param i32) (result i32) i32.const 1024)
            (data (i32.const 0) "\07")
            (func (export "shamir_call") (param i32 i32) (result i64) i64.const 1)
        )"#,
    )
    .expect("valid module");
    let target = 1024 * 1024;
    let payload_len = target - base.len() - 4;
    let mut wasm = base;
    wasm.push(0);
    encode_uleb(payload_len, &mut wasm);
    wasm.resize(target, 0);
    assert_eq!(wasm.len(), target);

    db.create_function_with_opts_as(
        name,
        FunctionSource::Wasm(&wasm),
        CreateFunctionOptions::default(),
        Actor::System,
    )
    .await
    .expect("create function");

    let before = store.function_catalogue_byte_count();
    let listed = db.list_functions_with_kind().await.expect("list functions");
    assert!(listed
        .iter()
        .any(|(listed_name, kind)| listed_name == name && *kind == ArtifactKind::Wasm));
    let listing_bytes = store.function_catalogue_byte_count() - before;
    assert!(listing_bytes > 0, "metadata read should be counted");
    assert!(
        listing_bytes < target / 10,
        "listing read {listing_bytes} bytes"
    );

    let before_full = store.function_catalogue_byte_count();
    store
        .load_function(name)
        .await
        .expect("positive-control full read")
        .expect("row");
    let full_bytes = store.function_catalogue_byte_count() - before_full;
    assert!(
        full_bytes > target,
        "full read counted only {full_bytes} bytes"
    );
}

fn encode_uleb(mut value: usize, out: &mut Vec<u8>) {
    loop {
        let mut byte = (value & 0x7f) as u8;
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if value == 0 {
            break;
        }
    }
}

#[tokio::test]
async fn callable_catalog_no_call_source_skips_catalogue_and_settings_reads() {
    let db = ShamirDb::init_memory().await.expect("db");
    let store = db.system_store();
    store.reset_function_catalogue_reads();
    store.reset_invocation_settings_reads();

    db.check_function_as(
        Actor::System,
        FunctionSource::Shamir("@entry scalar plain() -> i64 { return 1; }"),
        TierMode::Auto,
    )
    .await
    .expect("compile source without calls");

    assert_eq!(store.function_catalogue_read_count(), 0);
    assert_eq!(store.invocation_settings_read_count(), 0);
}

#[tokio::test]
async fn callable_catalog_reads_settings_once_for_multiple_candidate_rows() {
    let db = ShamirDb::init_memory().await.expect("db");
    for name in ["leaf0", "leaf1", "leaf2"] {
        let source =
            format!("@entry procedure {name}() -> {{ answer: i64 }} {{ return {{ answer: 7 }}; }}");
        db.create_function_with_opts_as(
            name,
            FunctionSource::Shamir(&source),
            CreateFunctionOptions::default(),
            Actor::System,
        )
        .await
        .expect("create callable candidate");
        db.set_resource_meta(&ResourcePath::function(name), &ResourceMeta::open())
            .await
            .expect("open candidate Execute metadata");
    }

    db.set_resource_meta(&ResourcePath::WasmCompiler, &ResourceMeta::open())
        .await
        .expect("let the user compile source");

    let store = db.system_store();
    store.reset_function_catalogue_reads();
    store.reset_invocation_settings_reads();
    db.check_function_as(
        Actor::User(7),
        FunctionSource::Shamir("@entry procedure plain() -> i64 { return 7; }"),
        TierMode::Auto,
    )
    .await
    .expect("compile source without calls as user");
    let baseline_settings_reads = store.invocation_settings_read_count();
    assert_eq!(store.function_catalogue_read_count(), 0);

    store.reset_function_catalogue_reads();
    store.reset_invocation_settings_reads();
    db.check_function_as(
        Actor::User(7),
        FunctionSource::Shamir(
            "@entry procedure caller() -> i64 { let result: { answer: i64 } = call(\"leaf0\", {}); return result.answer; }",
        ),
        TierMode::Auto,
    )
    .await
    .expect("compile source calling visible candidate");

    assert_eq!(store.function_catalogue_read_count(), 1);
    assert_eq!(
        store.invocation_settings_read_count(),
        baseline_settings_reads + 1
    );
}

#[tokio::test]
async fn rv_db_5977a782_missing_name_is_cached_without_catalogue_io() {
    let db = ShamirDb::init_memory().await.expect("db");
    let store = db.system_store();
    // Boot/init publishes the group-name snapshot (store.rs rebuild_group_names),
    // and groups.rs resolve_group_name treats a snapshot miss as authoritative:
    // a missing name is negative-cached without any full catalogue scan.
    // (Old code matched `Some(Some(id))` and fell through to a load_groups()
    // scan on every miss — this assertion fails there.)
    store.reset_catalogue_counts();
    let err = db
        .resolve_group_id(&GroupRef::Name {
            name: "missing".into(),
        })
        .await
        .expect_err("missing group");
    assert!(matches!(err, DbError::NotFound(_)), "got {err:?}");
    assert_eq!(store.full_catalogue_load_count(), 0);
    assert_eq!(store.group_name_cache_lookup_count(), 1);
    assert_eq!(store.catalogue_access_count(), 0);
    store.reset_catalogue_counts();
    let err = db
        .resolve_group_id(&GroupRef::Name {
            name: "missing".into(),
        })
        .await
        .expect_err("missing group");
    assert!(matches!(err, DbError::NotFound(_)), "got {err:?}");
    assert_eq!(store.full_catalogue_load_count(), 0);
    assert_eq!(store.group_name_cache_lookup_count(), 1);
    assert_eq!(store.catalogue_access_count(), 0);
}

#[tokio::test]
async fn rv_db_5977a782_group_name_resolution_is_keyed() {
    let shamir = ShamirDb::init_memory().await.expect("db");
    shamir
        .system_store()
        .save_group(17, "ops", &[], 0)
        .await
        .expect("save group");
    let store = shamir.system_store();
    store.reset_catalogue_counts();
    store
        .save_group(17, "ops", &[], 0)
        .await
        .expect("same-name save");
    assert_eq!(store.full_catalogue_load_count(), 0);
    store.reset_catalogue_counts();
    assert_eq!(
        shamir
            .resolve_group_id(&GroupRef::Name { name: "ops".into() })
            .await
            .expect("id"),
        17
    );
    assert_eq!(store.catalogue_access_count(), 0);
    shamir
        .system_store()
        .save_group(17, "operations", &[], 0)
        .await
        .expect("rename");
    assert!(shamir
        .resolve_group_id(&GroupRef::Name { name: "ops".into() })
        .await
        .is_err());
    assert_eq!(
        shamir
            .resolve_group_id(&GroupRef::Name {
                name: "operations".into()
            })
            .await
            .expect("renamed id"),
        17
    );
    shamir.system_store().remove_group(17).await.expect("drop");
    assert!(shamir
        .resolve_group_id(&GroupRef::Name {
            name: "operations".into()
        })
        .await
        .is_err());
}

#[tokio::test]
async fn rv_db_a7a29b02_factory_skip_has_repository_context_in_source() {
    let source = include_str!("../../shamir_db/db/db_management/catalogue_repair/open.rs");
    assert!(source.contains("skipping repository '{}/{}'"));
    assert!(source.contains("backend='{}', path={:?}"));
    assert!(source.contains("no factory available"));
}

#[tokio::test]
async fn failed_and_cancelled_catalogue_writes_publish_revocations_before_calls() {
    let db = ShamirDb::init_memory().await.unwrap();
    let store = db.system_store();
    let name = "revoked";
    db.register_fn(name, false, |_, _, _| async { Ok(QueryValue::Null) })
        .unwrap();
    let mut fields = new_map();
    fields.insert("name".to_string(), QueryValue::Str(name.into()));
    fields.insert("lang".to_string(), QueryValue::Str("rust".into()));
    fields.insert("kind".to_string(), ArtifactKind::Native.as_query_value());
    fields.insert(
        "source".to_string(),
        QueryValue::Str("x".repeat(1024 * 1024)),
    );
    let mut record = QueryValue::Map(fields);
    FunctionMeta::new(Visibility::Public, Security::Invoker, vec![], vec![])
        .inject_into(&mut record);
    let mut restricted = ResourceMeta::open();
    restricted.mode = 0o700;
    for cancel in [false, true] {
        store
            .save_function(name, &record, &ResourceMeta::open())
            .await
            .unwrap();
        db.invoke_function_as(name, Params::new(), Actor::User(7))
            .await
            .unwrap();
        if cancel {
            let tail = store.arm_durability_tail_rendezvous(1);
            {
                let write = store.save_function(name, &record, &restricted);
                tokio::pin!(write);
                tokio::select! {
                    () = tail.parked() => {},
                    result = &mut write => panic!("write missed rendezvous: {result:?}"),
                }
            } // Drop the caller after commit but before publication.
            assert!(futures::poll!(Box::pin(store.load_function_service(name))).is_pending());
            assert!(futures::poll!(Box::pin(store.remove_function(name))).is_pending());
            tail.release();
        } else {
            store.arm_durability_tail_faults(1);
            let before = store.function_catalogue_byte_count();
            store
                .save_function(name, &record, &restricted)
                .await
                .expect_err("post-commit fault");
            assert!(store.function_catalogue_byte_count() - before >= 1024 * 1024);
        }
        let before = store.function_catalogue_byte_count();
        assert!(db
            .invoke_function_as(name, Params::new(), Actor::User(7))
            .await
            .is_err());
        db.invoke_function_as(name, Params::new(), Actor::System)
            .await
            .unwrap();
        let rows = store.load_function_services().await.unwrap();
        assert!(rows.iter().any(
            |row| row.get("name").and_then(QueryValue::as_str) == Some(name)
                && ResourceMeta::from_record(row).mode == restricted.mode
        ));
        let bytes = store.function_catalogue_byte_count() - before;
        assert!((1..1024 * 100).contains(&bytes), "service reads: {bytes}");
    }
    // Model a recovery that could not publish. Even privileged calls
    // must not turn an unknown catalogue into a cache miss or a scan.
    store.invalidate_function_metadata_for_test();
    let before = store.function_catalogue_byte_count();
    assert!(db
        .invoke_function_as(name, Params::new(), Actor::System)
        .await
        .is_err());
    assert!(store.load_function_services().await.is_err());
    assert_eq!(store.function_catalogue_byte_count(), before);
    store.arm_durability_tail_faults(1);
    store
        .remove_function(name)
        .await
        .expect_err("post-delete fault");
    let before = store.function_catalogue_byte_count();
    assert!(store.load_function_service(name).await.unwrap().is_none());
    assert_eq!(store.function_catalogue_byte_count(), before);
}

#[tokio::test]
async fn invocation_reads_one_function_and_one_settings_snapshot() {
    let db = ShamirDb::init_memory().await.unwrap();
    db.register_fn("sample", false, |_, _, _| async {
        Ok(shamir_types::types::value::QueryValue::Null)
    })
    .unwrap();
    let mut fields = new_map();
    fields.insert("name".to_string(), QueryValue::Str("sample".to_string()));
    fields.insert("lang".to_string(), QueryValue::Str("rust".to_string()));
    fields.insert("kind".to_string(), ArtifactKind::Native.as_query_value());
    let mut record = QueryValue::Map(fields);
    FunctionMeta::new(Visibility::Public, Security::Invoker, vec![], vec![])
        .inject_into(&mut record);
    db.system_store()
        .save_function("sample", &record, &ResourceMeta::open())
        .await
        .unwrap();
    let store = db.system_store();
    let batch = db.new_batch_context();
    for variant in 0..4 {
        store.reset_function_catalogue_reads();
        store.reset_invocation_settings_reads();
        match variant {
            0 => {
                db.invoke_function_as("sample", Params::new(), Actor::User(7))
                    .await
            }
            1 => {
                db.invoke_function_with_batch_as("sample", Params::new(), &batch, Actor::User(7))
                    .await
            }
            2 => {
                db.invoke_function_in_db_as("db", "main", "sample", Params::new(), Actor::User(7))
                    .await
            }
            _ => {
                db.invoke_function_in_db_with_batch_as(
                    "db",
                    "main",
                    "sample",
                    Params::new(),
                    &batch,
                    Actor::User(7),
                )
                .await
            }
        }
        .unwrap();
        assert_eq!(store.function_catalogue_read_count(), 1);
        assert_eq!(store.invocation_settings_read_count(), 1);
    }
    db.set_resource_meta(
        &ResourcePath::FunctionNamespace,
        &ResourceMeta {
            owner: Actor::System,
            group: None,
            mode: 0o700,
        },
    )
    .await
    .unwrap();
    assert!(db
        .invoke_function_as("sample", Params::new(), Actor::User(7))
        .await
        .is_err());
}

#[tokio::test]
async fn rv_db_3eb43ac7_boot_groups_tables_before_repository_iteration() {
    let source = include_str!("../../shamir_db/db/db_management/catalogue_repair/open.rs");
    let grouping = source
        .find("= group_tables_by_repo(")
        .expect("boot grouping helper call");
    source[grouping..]
        .find("in repo_records.iter()")
        .expect("repository loop follows grouping call");
    assert_eq!(
        source.matches("group_tables_by_repo(").count(),
        1,
        "tables are grouped once, not per repository"
    );
}

#[tokio::test]
async fn rv_db_23a03103_load_repository_record_is_not_a_full_load() {
    let store = SystemStore::init(SystemStoreConfig::InMemory)
        .await
        .expect("store");
    store.reset_catalogue_counts();
    let result = store
        .load_repository_record("db", "repo")
        .await
        .expect("lookup");
    assert!(result.is_none());
    assert_eq!(store.full_catalogue_load_count(), 0);
}

#[tokio::test]
async fn rv_db_c58706f9_chmod_between_requests_is_not_memoized() {
    let db = ShamirDb::init_memory().await.expect("db");
    db.create_db("authdb").await.expect("database");
    db.set_resource_meta(&ResourcePath::database("authdb"), &ResourceMeta::open())
        .await
        .expect("open database");
    db.add_repo(
        "authdb",
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("items")),
    )
    .await
    .expect("repository");
    db.set_resource_meta(
        &ResourcePath::store("authdb", "main"),
        &ResourceMeta::open(),
    )
    .await
    .expect("open repository");
    let path = ResourcePath::table("authdb", "main", "items");
    db.set_resource_meta(
        &path,
        &ResourceMeta {
            owner: Actor::System,
            group: None,
            mode: 0o755,
        },
    )
    .await
    .expect("open table");
    let mut batch = Batch::new();
    batch.id(1);
    batch.query("first", Query::with_repo("main", "items").unwrap_build());
    let request = batch.try_build().expect("request");
    assert!(db
        .execute_as(Actor::User(7), "authdb", &request)
        .await
        .is_ok());
    db.set_resource_meta(
        &path,
        &ResourceMeta {
            owner: Actor::System,
            group: None,
            mode: 0o700,
        },
    )
    .await
    .expect("restrict table");
    let error = db
        .execute_as(Actor::User(7), "authdb", &request)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("unknown_table"));
    assert!(error.to_string().contains("table is unavailable"));
}

#[tokio::test]
async fn rv_db_c58706f9_batch_denial_names_table() {
    let db = ShamirDb::init_memory().await.expect("db");
    db.create_db("authdb").await.expect("database");
    db.set_resource_meta(&ResourcePath::database("authdb"), &ResourceMeta::open())
        .await
        .expect("open database");
    db.add_repo(
        "authdb",
        RepoConfig::new("main", BoxRepoFactory::in_memory())
            .add_table(TableConfig::new("allowed"))
            .add_table(TableConfig::new("private")),
    )
    .await
    .expect("repository");
    db.set_resource_meta(
        &ResourcePath::store("authdb", "main"),
        &ResourceMeta::open(),
    )
    .await
    .expect("open repository");
    for (name, mode) in [("allowed", 0o755), ("private", 0o700)] {
        db.set_resource_meta(
            &ResourcePath::table("authdb", "main", name),
            &ResourceMeta {
                owner: Actor::System,
                group: None,
                mode,
            },
        )
        .await
        .expect("table mode");
    }
    let mut batch = Batch::new();
    batch.id(1);
    batch.query(
        "public-read",
        Query::with_repo("main", "allowed").unwrap_build(),
    );
    batch.query(
        "private-read",
        Query::with_repo("main", "private").unwrap_build(),
    );
    let request = batch.try_build().expect("request");
    let error = db
        .execute_as(Actor::User(7), "authdb", &request)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("unknown_table"));
    assert!(error.to_string().contains("table is unavailable"));
}

#[tokio::test]
async fn rv_db_c58706f9_batch_auth_reads_shared_ancestors_once() {
    let db = ShamirDb::init_memory().await.expect("db");
    db.create_db("authdb").await.expect("database");
    db.set_resource_meta(&ResourcePath::database("authdb"), &ResourceMeta::open())
        .await
        .expect("open database");
    let config = RepoConfig::new("main", BoxRepoFactory::in_memory())
        .add_table(TableConfig::new("t0"))
        .add_table(TableConfig::new("t1"))
        .add_table(TableConfig::new("t2"))
        .add_table(TableConfig::new("t3"))
        .add_table(TableConfig::new("t4"))
        .add_table(TableConfig::new("t5"))
        .add_table(TableConfig::new("t6"))
        .add_table(TableConfig::new("t7"));
    db.add_repo("authdb", config).await.expect("repository");
    db.set_resource_meta(
        &ResourcePath::store("authdb", "main"),
        &ResourceMeta::open(),
    )
    .await
    .expect("open repository");
    for i in 0..8 {
        db.set_resource_meta(
            &ResourcePath::table("authdb", "main", format!("t{i}")),
            &ResourceMeta {
                owner: Actor::System,
                group: None,
                mode: 0o755,
            },
        )
        .await
        .expect("table mode");
    }
    let store = db.system_store();
    store.reset_catalogue_counts();
    let mut batch = Batch::new();
    batch.id(1);
    for i in 0..8 {
        batch.query(
            format!("q{i}"),
            Query::with_repo("main", format!("t{i}")).unwrap_build(),
        );
    }
    let request = batch.try_build().expect("build batch");
    let result = db.execute_as(Actor::User(7), "authdb", &request).await;
    assert!(result.is_ok());
    assert_eq!(store.catalogue_access_count(), 11);
}

/// L3-RV-TYPES-A7B1FCEC — deep-chain allocation oracle for the access-gate
/// folder traversal. Honest scope: the counter measures
/// `load_function_folder_path` CALLS during authorization of a deep folder
/// chain; the call body performs exactly one `path.join("/")` per call (see
/// validators.rs — the stored folder key IS the joined string, so a single
/// join per ancestor lookup is unavoidable and documented there). The oracle
/// therefore asserts calls == FunctionFolder-ancestors (S-1 for S segments),
/// i.e. one join per ancestor lookup. It counts calls, not allocated bytes:
/// the prefix joins still copy a quadratic number of segment bytes in total.
#[tokio::test]
async fn rv_types_a7b1fcec_folder_traversal_is_once_per_ancestor() {
    let shamir = ShamirDb::init_memory().await.expect("db");
    let store = shamir.system_store();
    let segments: Vec<String> = (0..8).map(|i| format!("seg{i}")).collect();
    let path = ResourcePath::function_folder(segments.clone());
    let actor = Actor::User(7);
    // Folder is never explicitly created → nearest-first ancestors fall back
    // to open defaults (mode 0o777); authorization must still visit EVERY
    // FunctionFolder ancestor, once each.
    store.reset_catalogue_counts();
    shamir
        .authorize_access(&actor, &path, crate::access::Action::Execute)
        .await
        .expect("open-by-default folder authorizes");
    // S-1 FunctionFolder ancestors (seg0..seg6) plus the target folder
    // itself — one folder lookup per traversed folder, nothing more.
    assert_eq!(store.folder_path_lookup_count(), segments.len());
    assert_eq!(store.full_catalogue_load_count(), 0);
}
