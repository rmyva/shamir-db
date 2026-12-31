//! Task #2641 regression: `handle_drop_user` must fail closed when the
//! ownership of the target cannot be resolved — with an admin port installed
//! but NO resolver, or a resolver that does not know the target — the port's
//! `drop_user` must NEVER be called. An unresolved drop could orphan
//! catalogue rows whose owner has vanished. The only safe meaning of an
//! unknown principal is "absent": refused without `IF EXISTS`, a provable
//! no-op (`existed: false`) with it.
//!
//! The doubles here are separate from the sibling suites' (`MockResolver`,
//! `RaceResolver`, `RecordingPort`) so none of them is touched.

use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use crate::engine::repo::repo_types::BoxRepoFactory;
use crate::engine::repo::RepoConfig;
use crate::engine::table::TableConfig;
use crate::shamir_db::{PortError, PrincipalInfo, PrincipalResolver, ShamirDb, UserAdminPort};
use shamir_types::access::Actor;

/// A resolver that knows exactly the given usernames (unscoped, id 0).
struct KnownNames(BTreeSet<&'static str>);

impl PrincipalResolver for KnownNames {
    fn resolve(&self, _id: u64) -> Option<PrincipalInfo> {
        None // only resolve_by_name matters here
    }
    fn resolve_by_name(&self, name: &str) -> Option<PrincipalInfo> {
        let principals = self.list();
        principals
            .iter()
            .find(|principal| principal.name == name)
            .or_else(|| {
                let login_form = name.to_lowercase();
                principals
                    .iter()
                    .find(|principal| principal.name == login_form)
            })
            .cloned()
    }
    fn list(&self) -> Vec<PrincipalInfo> {
        self.0
            .iter()
            .map(|name| PrincipalInfo {
                principal64: 0,
                name: (*name).to_string(),
                user_id: [0u8; 16],
                database: None,
                superuser: false,
            })
            .collect()
    }
}

/// Counts `drop_user` calls — the proof that the port was (or was not)
/// reached. Every other method fails loudly so an unexpected call cannot
/// pass silently.
struct CountingDropPort {
    drop_calls: Mutex<Vec<String>>,
    other_calls: AtomicUsize,
}

impl CountingDropPort {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            drop_calls: Mutex::new(Vec::new()),
            other_calls: AtomicUsize::new(0),
        })
    }

    fn drop_calls(&self) -> Vec<String> {
        self.drop_calls.lock().unwrap().clone()
    }
}

#[async_trait::async_trait]
impl UserAdminPort for CountingDropPort {
    async fn create_user(
        &self,
        _name: &str,
        _password: &str,
        _roles: Vec<String>,
        _database: Option<String>,
    ) -> Result<[u8; 16], PortError> {
        self.other_calls.fetch_add(1, Ordering::SeqCst);
        Err(PortError::other("unused in this test"))
    }
    async fn drop_user(&self, name: &str) -> Result<bool, PortError> {
        self.drop_calls.lock().unwrap().push(name.to_string());
        Ok(true)
    }
    async fn grant_role(&self, _user: &str, _role: &str) -> Result<(), PortError> {
        self.other_calls.fetch_add(1, Ordering::SeqCst);
        Err(PortError::other("unused in this test"))
    }
    async fn revoke_role(&self, _user: &str, _role: &str) -> Result<(), PortError> {
        self.other_calls.fetch_add(1, Ordering::SeqCst);
        Err(PortError::other("unused in this test"))
    }
    async fn set_superuser(&self, _user: &str, _on: bool) -> Result<(), PortError> {
        self.other_calls.fetch_add(1, Ordering::SeqCst);
        Err(PortError::other("unused in this test"))
    }
}

/// Build a ShamirDb with database "testdb"/repo "main"/table "users".
async fn setup() -> ShamirDb {
    let shamir = ShamirDb::init_memory().await.unwrap();
    let db = shamir.create_db("testdb").await.expect("create_db");
    let repo_config =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("users"));
    db.add_repo(repo_config).await.unwrap();
    shamir
}

/// Build a single-op batch request keyed by alias "op".
fn one_op(op: impl shamir_query_builder::batch::IntoBatchOp) -> crate::query::batch::BatchRequest {
    let mut b = Batch::new();
    b.id(1);
    b.op("op", op);
    b.try_build().expect("batch request encoding")
}

/// RED on the pre-#2641 code: with a port installed but NO resolver, the
/// ownership scan was skipped entirely and `port.drop_user("ghost")` WAS
/// invoked (deleting a directory entry whose ownership was never proven).
/// Now the drop fails closed with the existing typed `not_supported` fault
/// and the port must observe zero calls.
#[tokio::test]
async fn drop_user_with_port_but_no_resolver_fails_closed_and_skips_the_port() {
    let shamir = setup().await;
    let port = CountingDropPort::new();
    let shamir = shamir.with_user_admin_port(port.clone() as Arc<dyn UserAdminPort>);

    let req = one_op(ddl::drop_user("ghost").hmac("dummy").build().unwrap());
    let error = shamir
        .execute_as(Actor::System, "testdb", &req)
        .await
        .expect_err("a drop whose ownership cannot be resolved must fail closed");
    assert_eq!(
        error.code(),
        Some("not_supported"),
        "resolver absent must reuse the existing typed not_supported fault: {error}"
    );
    assert!(
        port.drop_calls().is_empty(),
        "the port must never be called with unresolved ownership"
    );
}

/// RED on the pre-#2641 code: a resolver installed but the target absent —
/// the `if let Some(user)` skip meant `port.drop_user("ghost")` ran anyway.
/// Now: refused with the existing typed `not_found` fault (the grant/revoke
/// path's unknown-user code), port untouched.
#[tokio::test]
async fn drop_user_of_an_unresolvable_principal_is_refused_before_the_port() {
    let shamir = setup().await;
    let port = CountingDropPort::new();
    let shamir = shamir
        .with_user_admin_port(port.clone() as Arc<dyn UserAdminPort>)
        .with_principal_resolver(Arc::new(KnownNames(BTreeSet::from(["present"]))));

    let req = one_op(ddl::drop_user("ghost").hmac("dummy").build().unwrap());
    let error = shamir
        .execute_as(Actor::System, "testdb", &req)
        .await
        .expect_err("an unknown principal without IF EXISTS must be refused");
    assert_eq!(
        error.code(),
        Some("not_found"),
        "an unknown principal must reuse the existing typed not_found fault: {error}"
    );
    assert!(
        port.drop_calls().is_empty(),
        "the port must never be called for an unresolvable principal"
    );
    assert_eq!(
        port.other_calls.load(Ordering::SeqCst),
        0,
        "no other port method may be reached either"
    );
}

/// Edge + intentional API preserved: WITH `IF EXISTS`, an unresolvable
/// principal is a provable no-op — nothing is dropped, so nothing can be
/// orphaned — and answers `existed: false` without touching the port.
#[tokio::test]
async fn drop_user_if_exists_of_an_unresolvable_principal_is_a_portless_no_op() {
    let shamir = setup().await;
    let port = CountingDropPort::new();
    let shamir = shamir
        .with_user_admin_port(port.clone() as Arc<dyn UserAdminPort>)
        .with_principal_resolver(Arc::new(KnownNames(BTreeSet::from(["present"]))));

    let req = one_op(
        ddl::drop_user("ghost")
            .if_exists()
            .hmac("dummy")
            .build()
            .unwrap(),
    );
    let response = shamir
        .execute_as(Actor::System, "testdb", &req)
        .await
        .expect("IF EXISTS over an unknown principal must be a silent no-op");
    let record = format!(
        "{:?}",
        response.results[&shamir_query_types::read::OpSlot(0)].records[0]
    );
    assert!(
        record.contains("ghost") && record.contains("Bool(false)"),
        "the reply must say existed: false, got {record}"
    );
    assert!(
        port.drop_calls().is_empty(),
        "even the no-op path must not call the port"
    );
}

/// Neighbouring path that must NOT change: a principal the resolver DOES
/// know still flows through the port and comes back as a real deletion.
#[tokio::test]
async fn drop_user_of_a_resolvable_principal_still_reaches_the_port() {
    let shamir = setup().await;
    let port = CountingDropPort::new();
    let shamir = shamir
        .with_user_admin_port(port.clone() as Arc<dyn UserAdminPort>)
        .with_principal_resolver(Arc::new(KnownNames(BTreeSet::from(["holder"]))));

    let req = one_op(ddl::drop_user("Holder").hmac("dummy").build().unwrap());
    let error = shamir
        .execute_as(Actor::System, "testdb", &req)
        .await
        .expect_err("alternate login-form spelling cannot delete a different stored name");
    assert_eq!(error.code(), Some("not_found"));
    assert!(error.to_string().contains("holder"), "{error}");
    assert!(port.drop_calls().is_empty());
}
