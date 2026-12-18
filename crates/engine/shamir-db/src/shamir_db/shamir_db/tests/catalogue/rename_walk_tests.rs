//! Parent UPDATE/DELETE issued through the PUBLIC `ShamirDb` API must still
//! succeed while the FK CHILD table's rename is in doubt: the write path's
//! read-only walks (reverse-FK cache rebuild) resolve the fenced child name
//! through `DbTableResolver::resolve_unfenced`, so the fence must not break
//! ordinary writes on the parent.

use crate::access::{Actor, ResourceMeta};
use crate::shamir_db::shamir_db::catalog::validate_catalogue_db_names;
use crate::shamir_db::shamir_db::{database_name_refusal_rule, is_reserved_db_name};
use crate::shamir_db::system_store::DatabaseIdentity;
use crate::shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_builder::filter;
use shamir_query_builder::write;
use shamir_query_builder::write::doc;
use shamir_query_builder::write::UpdateReturnMode;
use shamir_query_types::read::OpSlot;
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::QueryValue;

use crate::shamir_db::dict_scope::field_scope;

#[tokio::test]
async fn parent_update_and_delete_succeed_while_child_rename_in_doubt() {
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        let db = ShamirDb::init_memory().await.unwrap();
        db.create_db("fk-walk").await.unwrap();

        // Real repo with a real FK: employees.dept_id -> departments.dept_id
        // (NoAction, so the parent ops themselves are allowed to proceed).
        let mut b = Batch::new();
        b.id(1);
        b.create_repo(
            "cr",
            ddl::create_repo("main").tables(["departments", "employees"]),
        );
        db.execute(
            "fk-walk",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await
        .unwrap();

        // The rule path is a numeric IdPath (field-ID wire): mint the
        // dictionary entry first, then lower `dept_id` through the resolver.
        let rs0 = field_scope(&db, "fk-walk", "main", &["dept_id", "name"]).await;
        let dept_id_field = rs0.resolver.field("dept_id").expect("dept_id interned");
        let fk_id = RecordId::system("fk_walk_child_schema");
        let rules = vec![shamir_engine::validator::schema::FieldRule {
            path: shamir_query_types::read::IdPath::new(vec![dept_id_field]).expect("one segment"),
            ty: shamir_engine::validator::schema::type_tag::TypeTag::Int,
            constraints: shamir_engine::validator::schema::constraints::Constraints {
                foreign_key: Some(
                    shamir_engine::validator::schema::ForeignKeyRef::with_on_delete(
                        "departments",
                        dept_id_field,
                        shamir_query_types::admin::FkAction::NoAction,
                    ),
                ),
                required: true,
                ..Default::default()
            },
            keyset_safe: false,
        }];
        db.compile_table_schema("fk-walk", "main", "employees", fk_id, rules)
            .await
            .expect("child FK schema activation must succeed");

        // Seed one parent row + one referencing child row via the public API.
        let rs = rs0;
        let mut b = Batch::new();
        b.id(2);
        b.scopes([rs.scope.clone()]);
        b.try_insert(
            "ins_dept",
            write::insert("departments").row(
                doc()
                    .set("dept_id", 100)
                    .expect("literal doc field interns")
                    .set("name", "Engineering")
                    .expect("literal doc field interns"),
            ),
            &*rs.resolver,
        )
        .unwrap();
        db.execute(
            "fk-walk",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await
        .unwrap();

        let mut b = Batch::new();
        b.id(3);
        b.scopes([rs.scope.clone()]);
        b.try_insert(
            "ins_emp",
            write::insert("employees").row(
                doc()
                    .set("name", "Alice")
                    .expect("literal doc field interns")
                    .set("dept_id", 100)
                    .expect("literal doc field interns"),
            ),
            &*rs.resolver,
        )
        .unwrap();
        db.execute(
            "fk-walk",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await
        .unwrap();

        // Force the CHILD rename into the in-doubt (fenced) state: the direct
        // engine-level `rename_table_stores_with` + `InDoubt` outcome (same
        // pattern as the engine walk tests; `rename_table_as` itself refuses
        // schema-bearing tables, and the FK child carries a schema).
        let repo = db.get_db("fk-walk").unwrap().get_repo("main").unwrap();
        assert!(matches!(
            repo.rename_table_stores_with("employees", "employees2", |_| async {
                crate::engine::repo::RenamePersistOutcome::InDoubt(crate::DbError::Storage(
                    "uncertain".into(),
                ))
            })
            .await,
            Err(crate::DbError::Conflict(message)) if message.starts_with("rename in doubt:")
        ));
        assert!(repo.has_rename_in_doubt());
        assert!(matches!(
            repo.get_table("employees").await,
            Err(crate::DbError::Conflict(message)) if message.starts_with("rename in doubt:")
        ));

        // The setup inserts warmed the reverse-FK cache; drop it so the parent
        // operations below must rebuild it through `resolve_unfenced`.
        repo.fk_reverse_cache().invalidate();

        // Parent UPDATE via the public execute path: its reverse-FK walk must
        // resolve the fenced child through `resolve_unfenced` and succeed.
        let mut b = Batch::new();
        b.id(4);
        b.try_update(
            "upd_dept",
            write::update("departments")
                .scoped(std::rc::Rc::clone(&rs.resolver))
                .where_(filter::eq(&*rs.resolver, "dept_id", 100).unwrap())
                .set(doc().set("name", "Platform").unwrap())
                .returning(UpdateReturnMode::All),
        )
        .unwrap();
        let resp = db
            .execute(
                "fk-walk",
                &b.to_request_via_msgpack().expect("batch request encoding"),
            )
            .await
            .expect("parent update must succeed while the child is fenced");
        assert_eq!(resp.results[&OpSlot(0)].records.len(), 1);

        // Parent DELETE likewise: the read-only FK discovery walk must not
        // trip over the fence.
        repo.fk_reverse_cache().invalidate();
        let mut b = Batch::new();
        b.id(5);
        b.try_delete(
            "del_dept",
            write::delete("departments")
                .where_(filter::eq(&*rs.resolver, "dept_id", 100).unwrap())
                .returning(),
        )
        .unwrap();
        let resp = db
            .execute(
                "fk-walk",
                &b.to_request_via_msgpack().expect("batch request encoding"),
            )
            .await
            .expect("parent delete must succeed while the child is fenced");
        assert_eq!(resp.results[&OpSlot(0)].records.len(), 1);
    })
    .await
    .expect("fk walk test exceeded 30 seconds");
}
#[test]
fn reserved_database_names_apply_only_documented_normalization() {
    // Catches a regression in fixed-name ASCII case folding/trailing-dot-space normalization and generated-shape exactness below.
    for name in [
        "users",
        "Users",
        "USERS",
        "users.",
        "users ",
        "USERS.",
        "shamir_db_meta.redb",
        "__SYSTEM__",
        "__system__",
        "Users.",
        "server_meta",
        "cache",
        "counters",
        "audit",
        "audit_checkpoint",
        "api_tokens",
        "audit.log",
        "manifest.json",
        "backup.meta.json",
        "shamir_db_default_main.redb",
        "bootstrap_token.txt",
        "format.stamp",
        ".logical-import-receipt.json",
        ".shamir.lock",
        "wire_tables.mpack",
        "format.stamp.tmp",
        "shamir_db_meta.redb.shamirwal",
        "shamir_db_default_main.redb.shamirwal",
        "data.import.lock",
        "DATA.IMPORT.LOCK",
    ] {
        assert!(is_reserved_db_name(name), "{name:?} should be reserved");
    }
    for name in [
        "users2",
        "my_users",
        "audit_log",
        "users_dir",
        "cache_server",
        "server_meta2",
        "USERS~1",
        "user",
        "",
        "users .x",
        ".import.lock",
        "data.import.lockx",
    ] {
        assert!(!is_reserved_db_name(name), "{name:?} should be accepted");
    }
    assert!(database_name_refusal_rule("system").is_none());
    assert!(database_name_refusal_rule("SYSTEM").is_none());
    assert_eq!(
        database_name_refusal_rule("system."),
        Some("must not end in a dot or space")
    );
    assert_eq!(
        database_name_refusal_rule("SYSTEM "),
        Some("must not end in a dot or space")
    );
    assert!(!is_reserved_db_name("SYSTEM "));
    for name in [
        "CON", "con.txt", "PRN.log", "AUX", "NUL.ext", "COM1", "com9.txt", "LPT1", "lpt9.log",
    ] {
        assert!(database_name_refusal_rule(name).is_some(), "{name:?}");
    }
    assert_eq!(database_name_refusal_rule("report"), None);
    for name in ["trailing.", "trailing "] {
        assert_eq!(
            database_name_refusal_rule(name),
            Some("must not end in a dot or space")
        );
    }
    // Catches fixed-name case folding on backup controls, while ensuring matching is not broad prefix/suffix matching.
    assert!(is_reserved_db_name("Manifest.JSON"));
    for name in ["manifest.jsonx", "xbackup.meta.json"] {
        assert!(!is_reserved_db_name(name), "{name:?} should be accepted");
    }
    // Catches broad prefix, case-insensitive, length, character-class, and suffix matching in the generated-shape rules.
    let hash = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let hash32 = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    for name in [
        format!("seed-{}", &hash[..63]),
        format!("seed-{hash}a"),
        format!("seed-{}g", &hash[..63]),
        format!("SEED-{hash}"),
        format!("seed-{}A", &hash[..63]),
        "seed-".to_owned(),
        format!("seed-{hash}-attempt-"),
        format!("seed-{hash}-attempt-x"),
        format!("seed-{hash}-attempt-01"),
        format!("seed-{hash}-attempt-007"),
        format!("seed-{hash}-attempt-1-x"),
        "audit.log.0000000000000000001".to_owned(),
        "audit.log.x".to_owned(),
        "audit.log.0000000000000000000x".to_owned(),
    ] {
        assert!(!is_reserved_db_name(&name), "{name:?} should be accepted");
    }
    // Catches acceptance of forms that Rust integer parsing tolerates but the generator's Display output never emits.
    for name in [
        format!("seed-{hash}-attempt-01"),
        format!("seed-{hash}-attempt-007"),
        format!("seed-{hash}-attempt-+1"),
        format!("seed-{hash}-attempt--1"),
    ] {
        assert!(!is_reserved_db_name(&name), "{name:?} should be accepted");
    }
    // Catches over-reserving the exclusive u64::MAX range boundary.
    assert!(!is_reserved_db_name(&format!(
        "seed-{hash}-attempt-18446744073709551615"
    )));
    // Catches failure to reserve canonical generated attempts, including attempt zero from the generator's 0..u64::MAX range.
    assert!(is_reserved_db_name(&format!("seed-{hash}-attempt-0")));
    assert!(is_reserved_db_name(&format!("seed-{hash}-attempt-1")));
    // Catches missing/over-broad `.seed-` generated export staging shape rules.
    assert!(is_reserved_db_name(&format!(".seed-{hash32}")));
    for name in [
        format!(".seed-{}", &hash32[..31]),
        format!(".seed-{hash32}a"),
        format!(".seed-{}g", &hash32[..31]),
        format!(".seed-{}A", &hash32[..31]),
        format!("seed-{hash32}"),
    ] {
        assert!(!is_reserved_db_name(&name), "{name:?} should be accepted");
    }
    // Catches failure to reserve generated names and ensures attempt names use the same exact 64-lowercase-hex prefix.
    assert!(is_reserved_db_name(&format!("seed-{hash}")));
    assert!(is_reserved_db_name(&format!("seed-{hash}-attempt-7")));
    // Catches the fixed-inventory normalization intentionally not extending to generated shapes.
    assert!(!is_reserved_db_name(&format!("seed-{hash}.")));
    assert!(!is_reserved_db_name(&format!("seed-{hash}-attempt-7.")));
    // Catches failure to reserve exactly 20 ASCII digits as generated audit rotation archives.
    assert!(is_reserved_db_name("audit.log.00000000000000000001"));
}

#[test]
fn catalogue_validation_fails_closed_except_for_system_database() {
    let record = |name: &str| {
        let mut fields = new_map();
        fields.insert("name".into(), QueryValue::Str(name.into()));
        QueryValue::Map(fields)
    };
    for name in ["users", "users ", "Users"] {
        let error = validate_catalogue_db_names(&[record(name)]).unwrap_err();
        // Catches validation changing from the typed fail-closed error or losing the offending database name.
        assert!(matches!(error, crate::DbError::Validation(_)));
        assert!(error.to_string().contains(name));
    }
    assert!(validate_catalogue_db_names(&[record("system")]).is_ok());
    // Load keeps databases that the creation-time portability rules would now refuse.
    assert!(validate_catalogue_db_names(&[record("system.")]).is_ok());
    assert!(validate_catalogue_db_names(&[record("CON.txt")]).is_ok());
    assert!(validate_catalogue_db_names(&[record("__system__")]).is_ok());
    assert!(validate_catalogue_db_names(&[record("users2")]).is_ok());
    assert!(validate_catalogue_db_names(&[]).is_ok());
}

#[tokio::test]
async fn rename_refuses_reserved_destination() {
    let db = ShamirDb::init_memory().await.unwrap();
    db.create_db("ordinary").await.unwrap();
    let error = db
        .rename_db("ordinary", "users")
        .await
        .expect_err("reserved destination must be refused");
    assert!(matches!(error, crate::DbError::Validation(_)));
    assert!(error.to_string().contains("reserved"));
}
#[tokio::test]
async fn rename_refuses_normalized_reserved_destination_spellings() {
    let db = ShamirDb::init_memory().await.unwrap();
    db.create_db("ordinary").await.unwrap();
    // Exact `__system__`-only checks would accept the normalized reserved spellings.
    for name in ["Users", "USERS", "users.", "users ", "audit"] {
        let error = db
            .rename_db("ordinary", name)
            .await
            .expect_err("reserved destination must be refused");
        assert!(matches!(error, crate::DbError::Validation(_)));
        assert!(error.to_string().contains("reserved"));
    }
}

#[tokio::test]
async fn create_accepts_exact_system_database_name() {
    let db = ShamirDb::init_memory().await.unwrap();
    db.create_db_as_checked("system", Actor::System)
        .await
        .expect("system is a database name, distinct from the internal __system__ database");
    assert!(db.has_db("system"));
}

#[tokio::test]
async fn create_refuses_portability_names_with_rule_specific_validation() {
    let db = ShamirDb::init_memory().await.unwrap();
    for (name, rule) in [
        ("CON", "Windows device name"),
        ("con.txt", "Windows device name"),
        ("PRN.log", "Windows device name"),
        ("AUX", "Windows device name"),
        ("NUL.ext", "Windows device name"),
        ("COM1", "Windows device name"),
        ("COM9.txt", "Windows device name"),
        ("LPT1", "Windows device name"),
        ("LPT9.log", "Windows device name"),
        ("ending.", "end in a dot"),
        ("ending ", "end in a dot or space"),
    ] {
        let error = db
            .create_db_as_checked(name, Actor::System)
            .await
            .err()
            .expect("the name is refused");
        assert!(matches!(error, crate::DbError::Validation(_)));
        assert!(error.to_string().contains(rule), "{name:?}: {error}");
    }
}

#[tokio::test]
async fn create_refuses_case_insensitive_duplicate_database_names() {
    let db = ShamirDb::init_memory().await.unwrap();
    db.create_db("Customer").await.unwrap();
    let error = db
        .create_db("customer")
        .await
        .err()
        .expect("the case duplicate is refused");
    assert!(matches!(error, crate::DbError::Validation(_)));
    assert!(error.to_string().contains("ignoring ASCII case"));
}

#[tokio::test]
async fn rename_accepts_only_portable_destination_names() {
    let db = ShamirDb::init_memory().await.unwrap();
    db.create_db("ordinary").await.unwrap();
    db.rename_db("ordinary", "portable_name").await.unwrap();
    assert!(db.has_db("portable_name"));
    db.create_db("ordinary2").await.unwrap();
    for (name, rule) in [
        ("CON.txt", "Windows device name"),
        ("bad.", "end in a dot"),
        ("bad ", "end in a dot or space"),
    ] {
        let error = db.rename_db("ordinary2", name).await.unwrap_err();
        assert!(matches!(error, crate::DbError::Validation(_)));
        assert!(error.to_string().contains(rule), "{name:?}: {error}");
    }
}

#[tokio::test]
async fn rename_refuses_case_insensitive_duplicate_destination() {
    let db = ShamirDb::init_memory().await.unwrap();
    db.create_db("Customer").await.unwrap();
    db.create_db("ordinary").await.unwrap();
    let error = db.rename_db("ordinary", "customer").await.unwrap_err();
    assert!(matches!(error, crate::DbError::Validation(_)));
    assert!(error.to_string().contains("ignoring ASCII case"));
}

#[tokio::test]
async fn rename_refuses_case_insensitive_duplicate_source_name() {
    let db = ShamirDb::init_memory().await.unwrap();
    db.create_db("Customer").await.unwrap();
    let error = db.rename_db("Customer", "customer").await.unwrap_err();
    assert!(matches!(error, crate::DbError::Validation(_)));
    assert!(error.to_string().contains("ignoring ASCII case"));
}

#[tokio::test]
async fn create_accepts_non_reserved_names() {
    let db = ShamirDb::init_memory().await.unwrap();
    // Prefix/substring matching would incorrectly reject these valid names.
    for name in ["users2", "my_users", "audit_log"] {
        db.create_db(name).await.unwrap();
        assert!(db.has_db(name));
    }
}

#[tokio::test]
async fn rename_from_reserved_name_still_works() {
    // The live `users` row below is injected with save_database + map inserts, not a repository created by an earlier build; this pins only the from-side guard, not on-disk recovery.
    let db = ShamirDb::init_memory().await.unwrap();
    let identity = DatabaseIdentity::new();
    let mut fields = new_map();
    fields.insert("name".into(), QueryValue::Str("users".into()));
    fields.insert("identity".into(), QueryValue::Str(identity.to_string()));
    let record = QueryValue::Map(fields);
    db.system_store()
        .save_database(
            "users",
            &record,
            &ResourceMeta::owned_enforced(Actor::System),
        )
        .await
        .unwrap();
    db.dbs.insert(
        "users".to_string(),
        crate::engine::db_instance::db_instance::DbInstance::new(),
    );
    db.database_identities.insert("users".to_string(), identity);

    db.rename_db("users", "users_renamed").await.unwrap();

    assert!(db.has_db("users_renamed"));
    assert!(!db.has_db("users"));
}

#[tokio::test]
async fn create_refuses_reserved_names_with_validation_error() {
    let db = ShamirDb::init_memory().await.unwrap();
    for name in ["users", "Users", "USERS", "users."] {
        let result = db.create_db_as_checked(name, Actor::System).await;
        let error = match result {
            Err(error) => error,
            Ok(_) => panic!("reserved name {name:?} must be refused"),
        };
        assert!(matches!(error, crate::DbError::Validation(_)));
        assert!(error.to_string().contains("reserved"));
    }
}
