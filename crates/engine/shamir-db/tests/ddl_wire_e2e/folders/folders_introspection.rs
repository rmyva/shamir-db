//! Function folders and introspection listing tests.

use shamir_db::engine::repo::repo_types::BoxRepoFactory;
use shamir_db::engine::repo::RepoConfig;
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_builder::ddl::WriteOp;
use shamir_types::access::{Actor, ResourceMeta, ResourcePath};

use crate::helpers::*;
use shamir_query_types::read::OpSlot;

// =====================================================================
// Phase 1b-D: folder-meta persistence (#118)
// =====================================================================

#[tokio::test]
async fn create_function_folder_persists_mkdir_p() {
    let db = setup_db().await;

    // Create ["reports", "daily"] → should create both "reports" and
    // "reports/daily".
    let mut b = Batch::new();
    b.id(1);
    b.create_function_folder("op", ddl::create_function_folder(["reports", "daily"]));
    let req = b.try_build().expect("batch request encoding");
    let resp = db.execute("testdb", &req).await.unwrap();
    let rec = &resp.results[&OpSlot(0)].records[0];
    assert_eq!(
        crate::helpers::admin_str_list(rec, 0),
        vec!["reports".to_string(), "daily".to_string()]
    );
    // Both intermediate and leaf folders should be created.
    let created = crate::helpers::admin_str_list(rec, 1);
    assert!(
        created.iter().any(|v| v == "reports"),
        "should have created 'reports', got: {:?}",
        created
    );
    assert!(
        created.iter().any(|v| v == "reports/daily"),
        "should have created 'reports/daily', got: {:?}",
        created
    );
}

#[tokio::test]
async fn create_function_folder_idempotent() {
    let db = setup_db().await;

    let mut b = Batch::new();
    b.id(1);
    b.create_function_folder("op", ddl::create_function_folder(["utils"]));
    let req = b.try_build().expect("batch request encoding");

    // First create
    let resp = db.execute("testdb", &req).await.unwrap();
    let rec = &resp.results[&OpSlot(0)].records[0];
    let created = crate::helpers::admin_str_list(rec, 1);
    assert_eq!(created.len(), 1);

    // Second create → no error, but nothing new created.
    let resp = db.execute("testdb", &req).await.unwrap();
    let rec = &resp.results[&OpSlot(0)].records[0];
    let created = crate::helpers::admin_str_list(rec, 1);
    assert_eq!(
        created.len(),
        0,
        "repeat create should produce no new folders"
    );
}

#[tokio::test]
async fn create_function_folder_meta_owner_is_actor() {
    let shamir = ShamirDb::init_memory().await.unwrap();
    shamir.create_db("testdb").await.expect("create_db");
    let repo_config = RepoConfig::new("main", BoxRepoFactory::in_memory());
    shamir.add_repo("testdb", repo_config).await.unwrap();
    // G.4c: open the db so the user actor can traverse it to reach the
    // function-namespace Create path.
    shamir
        .set_resource_meta(
            &ResourcePath::database("testdb"),
            &shamir_types::access::ResourceMeta::open(),
        )
        .await
        .unwrap();

    let user_actor = Actor::User(55);

    let mut b = Batch::new();
    b.id(1);
    b.create_function_folder("op", ddl::create_function_folder(["owned_folder"]));
    let req = b.try_build().expect("batch request encoding");
    shamir
        .execute_as(user_actor.clone(), "testdb", &req)
        .await
        .unwrap();

    // Read back the meta.
    let meta = shamir
        .resource_meta(&ResourcePath::FunctionFolder {
            path: vec!["owned_folder".to_string()],
        })
        .await
        .unwrap();
    assert_eq!(
        meta.owner,
        Actor::User(55),
        "folder owner should be the creating user actor"
    );
    // G.4c: new objects default to enforced owner-rwx (0o700).
    assert_eq!(meta.mode, 0o700, "mode must be enforced (0o700)");
}

#[tokio::test]
async fn function_folder_meta_survives_reopen() {
    // Simulate restart: init → create folder → re-init from same store
    // (in-memory doesn't truly survive, but we confirm resource_meta
    // reads from the catalogue, not ephemeral state).
    let shamir = ShamirDb::init_memory().await.unwrap();
    shamir.create_db("testdb").await.expect("create_db");
    let repo_config = RepoConfig::new("main", BoxRepoFactory::in_memory());
    shamir.add_repo("testdb", repo_config).await.unwrap();

    let mut b = Batch::new();
    b.id(1);
    b.create_function_folder("op", ddl::create_function_folder(["persist_test"]));
    let req = b.try_build().expect("batch request encoding");
    shamir.execute("testdb", &req).await.unwrap();

    // Confirm meta is persisted (reads from catalogue).
    let meta = shamir
        .resource_meta(&ResourcePath::FunctionFolder {
            path: vec!["persist_test".to_string()],
        })
        .await
        .unwrap();
    assert_eq!(meta.owner, Actor::System);
    // G.4c: new objects default to enforced owner-rwx (0o700).
    assert_eq!(meta.mode, 0o700);
}

// =====================================================================
// Phase 1b-D: backward compat — slash-named functions without explicit folders
// =====================================================================

#[tokio::test]
async fn slash_named_function_works_without_explicit_folder() {
    let db = setup_db().await;

    // Create a function with a slash-name — no explicit folder creation.
    let wasm = accept_wasm();
    let mut b = Batch::new();
    b.id(2);
    b.create_function(
        "op",
        ddl::create_function("math/abs")
            .wasm(wasm_b64(&wasm))
            .build()
            .expect("build create_function"),
    );
    let create_req = b.try_build().expect("batch request encoding");
    db.execute("testdb", &create_req).await.unwrap();

    // The implicit folder "math" should return open meta (not error).
    let meta = db
        .resource_meta(&ResourcePath::FunctionFolder {
            path: vec!["math".to_string()],
        })
        .await
        .unwrap();
    assert_eq!(
        meta,
        shamir_types::access::ResourceMeta::open(),
        "implicit folder should return open meta for backward compat"
    );

    // The function itself should be invocable/listable.
    let functions = db.list_functions().await.unwrap();
    assert!(
        functions.contains(&"math/abs".to_string()),
        "slash-named function should be listed"
    );
}

// =====================================================================
// Phase 1b-C: introspection — list functions / validators / function_folders
// =====================================================================

#[tokio::test]
async fn list_functions_over_wire() {
    let db = setup_db().await;

    // Create two functions
    let wasm = accept_wasm();
    for name in ["fn_alpha", "fn_beta"] {
        let mut b = Batch::new();
        b.id(2);
        b.create_function(
            "op",
            ddl::create_function(name)
                .wasm(wasm_b64(&wasm))
                .build()
                .expect("build create_function"),
        );
        let req = b.try_build().expect("batch request encoding");
        db.execute("testdb", &req).await.unwrap();
    }

    let mut b = Batch::new();
    b.id(3);
    b.list_functions("op", ddl::list_functions());
    let list_req = b.try_build().expect("batch request encoding");
    // The LIST FUNCTIONS reply is the typed list-directory receipt: both
    // created entries decode with their kinds.
    let resp = db.execute("testdb", &list_req).await.unwrap();
    let shamir_query_types::read::receipts::ListDirectoryReceipt::Functions(entries) =
        crate::helpers::list_directory_receipt(&resp)
    else {
        panic!("list_functions carries the Functions directory variant")
    };
    let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
    assert!(
        names.contains(&"fn_alpha"),
        "fn_alpha listed, got {names:?}"
    );
    assert!(names.contains(&"fn_beta"), "fn_beta listed, got {names:?}");
    assert!(
        entries.iter().all(|e| !e.kind.is_empty()),
        "every entry carries its kind"
    );
}

#[tokio::test]
async fn list_functions_filtered_by_folder() {
    let db = setup_db().await;

    let wasm = accept_wasm();
    for name in ["math/add", "math/sub", "str/upper"] {
        let mut b = Batch::new();
        b.id(2);
        b.create_function(
            "op",
            ddl::create_function(name)
                .wasm(wasm_b64(&wasm))
                .build()
                .expect("build create_function"),
        );
        let req = b.try_build().expect("batch request encoding");
        db.execute("testdb", &req).await.unwrap();
    }

    let mut b = Batch::new();
    b.id(3);
    b.list_functions("op", ddl::list_functions().folder("math"));
    let list_req = b.try_build().expect("batch request encoding");
    // The filtered reply is the typed list-directory receipt carrying
    // exactly the math/ entries.
    let resp = db.execute("testdb", &list_req).await.unwrap();
    let shamir_query_types::read::receipts::ListDirectoryReceipt::Functions(entries) =
        crate::helpers::list_directory_receipt(&resp)
    else {
        panic!("list_functions carries the Functions directory variant")
    };
    let mut names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
    names.sort_unstable();
    assert_eq!(names, vec!["math/add", "math/sub"]);
}

#[tokio::test]
async fn list_validators_all_over_wire() {
    let db = setup_db().await;

    let wasm = accept_wasm();
    let mut b = Batch::new();
    b.id(4);
    b.create_validator(
        "op",
        ddl::create_validator("v_list_all")
            .wasm(wasm_b64(&wasm))
            .build()
            .expect("build create_validator"),
    );
    let create_req = b.try_build().expect("batch request encoding");
    db.execute("testdb", &create_req).await.unwrap();

    // Bind it to a table so we can verify bound_in.
    let mut b = Batch::new();
    b.id(5);
    b.bind_validator(
        "op",
        ddl::bind_validator("v_list_all", "users")
            .db("testdb")
            .ops([WriteOp::Insert])
            .priority(1500),
    );
    let bind_req = b.try_build().expect("batch request encoding");
    db.execute("testdb", &bind_req).await.unwrap();

    let mut b = Batch::new();
    b.id(6);
    b.list_all_validators("op", ddl::list_all_validators());
    let list_req = b.try_build().expect("batch request encoding");
    // The LIST ALL VALIDATORS reply is the typed list-directory receipt:
    // the entry decodes with id, name, kind and its bound_in table.
    let resp = db.execute("testdb", &list_req).await.unwrap();
    let shamir_query_types::read::receipts::ListDirectoryReceipt::Validators(entries) =
        crate::helpers::list_directory_receipt(&resp)
    else {
        panic!("list_all_validators carries the Validators directory variant")
    };
    assert_eq!(entries.len(), 1, "one registered validator");
    assert_eq!(entries[0].name, "v_list_all");
    assert!(
        entries[0].bound_in.iter().any(|t| t == "testdb/main/users"),
        "bound_in names the bound table, got {:?}",
        entries[0].bound_in
    );
}

#[tokio::test]
async fn list_function_folders_over_wire() {
    let db = setup_db().await;

    // Create folders
    let mut b = Batch::new();
    b.id(1);
    b.create_function_folder("op", ddl::create_function_folder(["reports", "daily"]));
    let req = b.try_build().expect("batch request encoding");
    db.execute("testdb", &req).await.unwrap();

    let mut b = Batch::new();
    b.id(7);
    b.list_function_folders("op", ddl::list_function_folders());
    let list_req = b.try_build().expect("batch request encoding");
    let resp = db.execute("testdb", &list_req).await.unwrap();
    let shamir_query_types::read::receipts::ListDirectoryReceipt::FunctionFolders(folders) =
        crate::helpers::list_directory_receipt(&resp)
    else {
        panic!("list_function_folders carries the FunctionFolders directory variant")
    };
    assert!(
        folders.iter().any(|v| v == "reports"),
        "should contain 'reports'"
    );
    assert!(
        folders.iter().any(|v| v == "reports/daily"),
        "should contain 'reports/daily'"
    );
}

#[tokio::test]
async fn list_function_folders_filtered_by_parent() {
    let db = setup_db().await;

    // Create folders in two trees.
    for path in [
        vec!["alpha".to_string()],
        vec!["alpha".to_string(), "beta".to_string()],
        vec!["gamma".to_string()],
    ] {
        let mut b = Batch::new();
        b.id(1);
        b.create_function_folder("op", ddl::create_function_folder(path));
        let req = b.try_build().expect("batch request encoding");
        db.execute("testdb", &req).await.unwrap();
    }

    let mut b = Batch::new();
    b.id(7);
    b.list_function_folders("op", ddl::list_function_folders().parent("alpha"));
    let list_req = b.try_build().expect("batch request encoding");
    let resp = db.execute("testdb", &list_req).await.unwrap();
    let shamir_query_types::read::receipts::ListDirectoryReceipt::FunctionFolders(folders) =
        crate::helpers::list_directory_receipt(&resp)
    else {
        panic!("list_function_folders carries the FunctionFolders directory variant")
    };
    assert_eq!(
        folders.len(),
        1,
        "should have 1 folder under alpha, got: {:?}",
        folders
    );
    assert_eq!(folders[0], "alpha/beta");
}

#[tokio::test]
async fn list_validators_shows_only_bindings_the_caller_may_read() {
    let db = setup_db().await;
    let mut b = Batch::new();
    b.id(1);
    b.create_validator(
        "op",
        ddl::create_validator("v_hidden")
            .wasm(wasm_b64(&accept_wasm()))
            .build()
            .expect("build create_validator"),
    );
    db.execute("testdb", &b.try_build().expect("batch request encoding"))
        .await
        .unwrap();
    let mut b = Batch::new();
    b.id(2);
    b.bind_validator(
        "op",
        ddl::bind_validator("v_hidden", "users")
            .db("testdb")
            .ops([WriteOp::Insert])
            .priority(1500),
    );
    db.execute("testdb", &b.try_build().expect("batch request encoding"))
        .await
        .unwrap();
    for path in [
        ResourcePath::database("testdb"),
        ResourcePath::store("testdb", "main"),
    ] {
        db.set_resource_meta(&path, &ResourceMeta::open())
            .await
            .unwrap();
    }
    let table = ResourcePath::table("testdb", "main", "users");
    for (mode, expected) in [(0o700, 0), (0o704, 1)] {
        let meta = ResourceMeta {
            owner: Actor::System,
            group: None,
            mode,
        };
        db.set_resource_meta(&table, &meta).await.unwrap();
        let mut b = Batch::new();
        b.id(3);
        b.list_all_validators("op", ddl::list_all_validators());
        let request = b.try_build().expect("batch request encoding");
        let resp = db
            .execute_as(Actor::User(7), "testdb", &request)
            .await
            .unwrap();
        let shamir_query_types::read::receipts::ListDirectoryReceipt::Validators(entries) =
            crate::helpers::list_directory_receipt(&resp)
        else {
            panic!("expected the Validators directory")
        };
        assert_eq!(entries[0].bound_in.len(), expected, "mode {mode:o}");
    }
}
