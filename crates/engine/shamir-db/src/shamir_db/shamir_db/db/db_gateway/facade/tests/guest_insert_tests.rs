use super::super::FacadeDbGateway;
use crate::access::{Actor, ResourceMeta, ResourcePath};
use crate::engine::function::{DbGateway, DbGatewayError};
use crate::engine::repo::repo_types::BoxRepoFactory;
use crate::engine::repo::RepoConfig;
use crate::engine::table::TableConfig;
use crate::types::common::new_map;
use crate::types::value::QueryValue;
use crate::ShamirDb;
use shamir_types::core::interner::quota::{
    MAX_REGISTRATION_NAMES_PER_REQUEST, MAX_REGISTRATION_NAME_BYTES,
};

async fn open_facade() -> (ShamirDb, FacadeDbGateway) {
    let shamir = ShamirDb::init_memory().await.unwrap();
    shamir.create_db("testdb").await.expect("create_db");
    let config =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("items"));
    shamir.add_repo("testdb", config).await.unwrap();
    let open = ResourceMeta::open();
    shamir
        .set_resource_meta(&ResourcePath::database("testdb"), &open)
        .await
        .unwrap();
    shamir
        .set_resource_meta(&ResourcePath::store("testdb", "main"), &open)
        .await
        .unwrap();
    shamir
        .set_resource_meta(&ResourcePath::table("testdb", "main", "items"), &open)
        .await
        .unwrap();
    let gateway = FacadeDbGateway {
        shamir: shamir.clone(),
        db_name: "testdb".to_string(),
        actor: Actor::User(1),
    };
    (shamir, gateway)
}

fn doc_with(names: &[String]) -> QueryValue {
    let mut map = new_map();
    for (i, name) in names.iter().enumerate() {
        map.insert(name.clone(), QueryValue::Int(i as i64));
    }
    QueryValue::Map(map)
}

async fn dictionary_len(shamir: &ShamirDb) -> usize {
    let repo = shamir
        .get_db("testdb")
        .and_then(|db| db.get_repo("main"))
        .expect("repo present");
    let manager = repo.repo_interner().await.unwrap();
    let interner = manager.get().await.unwrap();
    interner.len()
}

#[tokio::test]
async fn guest_insert_on_denied_table_leaves_dictionary_untouched() {
    let (shamir, gateway) = open_facade().await;
    let denied = ResourceMeta {
        owner: Actor::User(2),
        group: None,
        mode: 0o700,
    };
    shamir
        .set_resource_meta(&ResourcePath::table("testdb", "main", "items"), &denied)
        .await
        .unwrap();

    gateway
        .insert("main", "items", doc_with(&["leak_field".to_string()]))
        .await
        .expect_err("insert on denied table must fail");

    let repo = shamir
        .get_db("testdb")
        .and_then(|db| db.get_repo("main"))
        .expect("repo present");
    let manager = repo.repo_interner().await.unwrap();
    let interner = manager.get().await.unwrap();
    assert_eq!(interner.len(), 0);
    assert!(interner.get_ind("leak_field").is_none());
}

#[tokio::test]
async fn guest_insert_on_missing_table_leaves_dictionary_untouched() {
    let (shamir, gateway) = open_facade().await;

    gateway
        .insert(
            "main",
            "missing_table",
            doc_with(&["ghost_field".to_string()]),
        )
        .await
        .expect_err("insert on missing table must fail");

    let repo = shamir
        .get_db("testdb")
        .and_then(|db| db.get_repo("main"))
        .expect("repo present");
    let manager = repo.repo_interner().await.unwrap();
    let interner = manager.get().await.unwrap();
    assert_eq!(interner.len(), 0);
    assert!(interner.get_ind("ghost_field").is_none());
}

#[tokio::test]
async fn guest_insert_on_open_table_registers_names() {
    let (shamir, gateway) = open_facade().await;
    let mut map = new_map();
    map.insert("id".to_string(), QueryValue::Int(1));
    map.insert("name".to_string(), QueryValue::Int(2));

    gateway
        .insert("main", "items", QueryValue::Map(map))
        .await
        .expect("insert on open table succeeds");

    let repo = shamir
        .get_db("testdb")
        .and_then(|db| db.get_repo("main"))
        .expect("repo present");
    let manager = repo.repo_interner().await.unwrap();
    let interner = manager.get().await.unwrap();
    assert!(interner.get_ind("id").is_some());
    assert!(interner.get_ind("name").is_some());
}

#[tokio::test]
async fn overlong_name_refused_on_gateway_registration_paths() {
    let (shamir, gateway) = open_facade().await;
    let long = "a".repeat(MAX_REGISTRATION_NAME_BYTES + 1);

    let error = gateway
        .insert("main", "items", doc_with(std::slice::from_ref(&long)))
        .await
        .expect_err("overlong insert key must be refused");
    assert!(error.to_string().contains("field registration rejected"));
    assert_eq!(dictionary_len(&shamir).await, 0);

    let blob = QueryValue::List(vec![QueryValue::Str(long)])
        .to_bytes()
        .expect("names blob encodes");
    gateway
        .touch_fields("main", blob.as_ref())
        .await
        .expect_err("overlong touch name must be refused");
    assert_eq!(dictionary_len(&shamir).await, 0);

    let (shamir, gateway) = open_facade().await;
    let max = "b".repeat(MAX_REGISTRATION_NAME_BYTES);
    gateway
        .insert("main", "items", doc_with(std::slice::from_ref(&max)))
        .await
        .expect("256-byte key name is accepted");
    let repo = shamir
        .get_db("testdb")
        .and_then(|db| db.get_repo("main"))
        .expect("repo present");
    let manager = repo.repo_interner().await.unwrap();
    let interner = manager.get().await.unwrap();
    assert!(interner.get_ind(max.as_str()).is_some());
}

#[tokio::test]
async fn guest_insert_enforces_per_request_name_and_byte_caps() {
    let (shamir, gateway) = open_facade().await;
    let names: Vec<String> = (0..MAX_REGISTRATION_NAMES_PER_REQUEST + 1)
        .map(|i| format!("f{i}"))
        .collect();
    let error = gateway
        .insert("main", "items", doc_with(&names))
        .await
        .expect_err("too many names must be refused");
    assert!(error.to_string().contains("too many names in request"));
    assert_eq!(dictionary_len(&shamir).await, 0);

    let (shamir, gateway) = open_facade().await;
    let names: Vec<String> = (0..241).map(|i| format!("{i:0>256}")).collect();
    let error = gateway
        .insert("main", "items", doc_with(&names))
        .await
        .expect_err("oversized request must be refused");
    assert!(error.to_string().contains("request too large"));
    assert_eq!(dictionary_len(&shamir).await, 0);
}

#[test]
fn registration_quota_refusal_keeps_the_structured_code() {
    match super::super::registration_quota_error("field") {
        DbGatewayError::ExecutionSource { code, message, .. } => {
            assert_eq!(code.as_deref(), Some("interner_quota_exceeded"));
            assert!(message.contains("field"), "{message}");
        }
        other => panic!("expected a structured quota refusal, got {other:?}"),
    }
}

/// A function runs with its caller's rights: rights on one table are enough to
/// insert into it, a right to read it is not.
#[tokio::test]
async fn guest_insert_needs_rights_on_the_table_only() {
    let (shamir, gateway) = open_facade().await;
    let meta = |mode| ResourceMeta {
        owner: Actor::System,
        group: None,
        mode,
    };
    let table = ResourcePath::table("testdb", "main", "items");
    shamir
        .set_resource_meta(&ResourcePath::store("testdb", "main"), &meta(0o711))
        .await
        .unwrap();
    shamir
        .set_resource_meta(&table, &meta(0o704))
        .await
        .unwrap();
    gateway
        .insert("main", "items", doc_with(&["refused".to_string()]))
        .await
        .expect_err("a reader inserts nothing");
    assert_eq!(dictionary_len(&shamir).await, 0);

    shamir
        .set_resource_meta(&table, &meta(0o706))
        .await
        .unwrap();
    gateway
        .insert("main", "items", doc_with(&["mine".to_string()]))
        .await
        .expect("a table writer inserts");
    gateway
        .dictionary_payload("main", 0)
        .await
        .expect("and reads the dictionary");
}
