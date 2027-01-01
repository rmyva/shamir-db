//! Task #2630 regression: `DROP USER`'s ownership check must be serialised
//! against concurrent owner-stamping catalogue creates by the ownership
//! gate (`ShamirDb::ownership_gate`).
//!
//! This module holds ONLY the race test and its doubles. It was moved out of
//! `admin_access_validation_tests.rs` so that file stays under the 1000-line
//! layout limit; the resolver here is a SEPARATE, stateful double (the unit
//! `MockResolver` there stays untouched for the other tests).

use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use std::collections::BTreeSet;
use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};

use crate::engine::repo::repo_types::BoxRepoFactory;
use crate::engine::repo::RepoConfig;
use crate::engine::table::TableConfig;
use crate::shamir_db::{PortError, PrincipalInfo, PrincipalResolver, ShamirDb, UserAdminPort};
use shamir_types::access::{principal64_from_username, Actor, ResourceMeta, ResourcePath};

/// Shared "directory" state: the set of principal64s that the in-flight
/// `DROP USER` has removed. The resolver consults it (resolve/list skip
/// dropped ids) and the [`GatedDropPort`] mutates it INSIDE `drop_user`,
/// after the gate wait — modelling "the directory entry is gone once the
/// drop commits".
#[derive(Clone, Default)]
struct DroppedDirectory(Arc<RwLock<BTreeSet<u64>>>);

impl DroppedDirectory {
    fn drop_principal(&self, p64: u64) {
        self.0.write().unwrap().insert(p64);
    }

    fn is_dropped(&self, p64: u64) -> bool {
        self.0.read().unwrap().contains(&p64)
    }
}

/// Stateful test double: resolves the fixture principals EXCEPT the ones
/// already dropped from [`DroppedDirectory`].
struct RaceResolver {
    dropped: DroppedDirectory,
}

struct CountingResolver {
    dropped: DroppedDirectory,
    ownership_gate: Arc<tokio::sync::RwLock<()>>,
    name_resolutions: Arc<AtomicUsize>,
    resolved_under_gate: Arc<std::sync::atomic::AtomicBool>,
}

impl PrincipalResolver for CountingResolver {
    fn resolve(&self, p64: u64) -> Option<PrincipalInfo> {
        if self.dropped.is_dropped(p64) {
            return None;
        }
        fixture_principals()
            .into_iter()
            .find(|principal| principal.principal64 == p64)
    }

    fn resolve_by_name(&self, name: &str) -> Option<PrincipalInfo> {
        self.name_resolutions.fetch_add(1, Ordering::SeqCst);
        if self.ownership_gate.try_read().is_err() {
            self.resolved_under_gate.store(true, Ordering::SeqCst);
        }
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
        fixture_principals()
            .into_iter()
            .filter(|principal| !self.dropped.is_dropped(principal.principal64))
            .collect()
    }
}

/// The fixture principal set. Deterministic, derived from the same
/// `principal64_from_username` projection the real directory uses.
fn fixture_principals() -> Vec<PrincipalInfo> {
    ["alice", "bob"]
        .iter()
        .map(|name| PrincipalInfo {
            principal64: principal64_from_username(name),
            name: name.to_string(),
            user_id: [0u8; 16],
            database: None,
            superuser: false,
        })
        .collect()
}

impl PrincipalResolver for RaceResolver {
    fn resolve(&self, p64: u64) -> Option<PrincipalInfo> {
        if self.dropped.is_dropped(p64) {
            return None;
        }
        fixture_principals()
            .into_iter()
            .find(|p| p.principal64 == p64)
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
        fixture_principals()
            .into_iter()
            .filter(|p| !self.dropped.is_dropped(p.principal64))
            .collect()
    }
}

/// Test double [`UserAdminPort`] whose `drop_user` parks on a
/// `tokio::sync::Notify` gate: it signals `entered` the moment the handler
/// reaches the port call (i.e. AFTER the ownership check passed, while
/// `handle_drop_user` holds the ownership gate EXCLUSIVE), then waits until
/// the test releases the gate. After the wait it removes the victim's
/// principal64 from the [`DroppedDirectory`] — the drop commits, the
/// directory entry is gone.
struct GatedDropPort {
    entered: tokio::sync::mpsc::UnboundedSender<()>,
    gate: Arc<tokio::sync::Notify>,
    dropped: DroppedDirectory,
    victim: u64,
    calls: Arc<AtomicUsize>,
}

#[async_trait::async_trait]
impl UserAdminPort for GatedDropPort {
    async fn create_user(
        &self,
        _name: &str,
        _password: &str,
        _roles: Vec<String>,
        _database: Option<String>,
    ) -> Result<[u8; 16], PortError> {
        Err(PortError::other("unused in this test"))
    }

    async fn drop_user(&self, _name: &str) -> Result<bool, PortError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        // Reached only after `handle_drop_user`'s ownership check passed,
        // while the ownership gate is held EXCLUSIVE by that handler.
        let _ = self.entered.send(());
        self.gate.notified().await;
        // The drop commits: the directory entry is gone from here on.
        self.dropped.drop_principal(self.victim);
        Ok(true)
    }

    async fn grant_role(&self, _user: &str, _role: &str) -> Result<(), PortError> {
        Err(PortError::other("unused in this test"))
    }

    async fn revoke_role(&self, _user: &str, _role: &str) -> Result<(), PortError> {
        Err(PortError::other("unused in this test"))
    }

    async fn set_superuser(&self, _user: &str, _on: bool) -> Result<(), PortError> {
        Err(PortError::other("unused in this test"))
    }
}

/// The invariant: when `DROP USER` completes, either it was REFUSED with the
/// `validation` ownership conflict, or the drop succeeded AND the concurrent
/// owner-stamping create was REFUSED, leaving NO catalogue row owned by the
/// dropped principal.
///
/// RED/GREEN (task #2630):
///
/// - RED on the PRE-repair code: the drop's `owned_objects` check runs
///   before the port call, nothing serialises that window, the concurrent
///   `CREATE TABLE` as alice commits INSIDE the parked window (stamping
///   `ResourceMeta::owned_enforced(alice)` in `table_management.rs`), the
///   drop then succeeds — the no-orphan assert fires.
/// - GREEN after the repair, both orderings:
///   * create-wins-first — the create's read guard (acquired before its
///     `save_table` stamp) is released when the save returns; the drop then
///     takes the gate EXCLUSIVE, its `owned_objects` sees alice's row and
///     refuses with `validation`;
///   * drop-wins-first (the case this test drives) — the parked drop holds
///     the gate EXCLUSIVE. The create future is pinned locally (not spawned
///     and forgotten) and polled through a per-instance `Notify` seam on
///     `ShamirDb` (cfg(test) only): the gate's SHARED acquisition in
///     `add_table_as_locked` notifies the probe the moment it actually
///     suspends behind the EXCLUSIVE holder, so the test can PROVE the
///     create was blocked at the gate while the drop was parked (and fail
///     loudly if the create completes inside that window instead). After
///     `notify_one()` the drop commits, alice stops resolving, so the
///     create's `ensure_owner_alive` refuses BEFORE its `save_table` — no
///     row, no orphan. The refusal is an UNTYPED `QueryError` (`code: None`):
///     the admin create-table handler strips the inner `DbError` code
///     (`admin_ddl/admin_table_index.rs`'s `err` closure). The test then
///     requires ALL FOUR outcomes: the gate-blocked proof, DROP success,
///     the create refusal, and NO catalogue row for the table.
#[tokio::test]
async fn drop_user_racing_concurrent_object_creation_must_not_leave_an_orphaned_owner() {
    let (entered_tx, mut entered_rx) = tokio::sync::mpsc::unbounded_channel();
    let gate = Arc::new(tokio::sync::Notify::new());
    let dropped = DroppedDirectory::default();
    let alice = principal64_from_username("alice");
    let drop_calls = Arc::new(AtomicUsize::new(0));
    let port: Arc<dyn UserAdminPort> = Arc::new(GatedDropPort {
        entered: entered_tx,
        gate: gate.clone(),
        dropped: dropped.clone(),
        victim: alice,
        calls: drop_calls.clone(),
    });
    let shamir = ShamirDb::init_memory()
        .await
        .unwrap()
        .with_principal_resolver(Arc::new(RaceResolver {
            dropped: dropped.clone(),
        }))
        .with_user_admin_port(port);
    shamir.create_db("testdb").await.expect("create_db");
    let repo_config =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("items"));
    shamir.add_repo("testdb", repo_config).await.unwrap();

    // Open the database/store ancestors so the fixture user may create a
    // table (mirrors the neighbouring suite's fixtures).
    let open = ResourceMeta::open();
    shamir
        .set_resource_meta(&ResourcePath::database("testdb"), &open)
        .await
        .unwrap();
    shamir
        .set_resource_meta(&ResourcePath::store("testdb", "main"), &open)
        .await
        .unwrap();

    // Arm the per-instance gate probe (cfg(test) seam, task #2630): from
    // here on, the gate's SHARED acquisition notifies `gate_blocked` the
    // moment it actually suspends behind the EXCLUSIVE holder.
    let gate_blocked = Arc::new(tokio::sync::Notify::new());
    shamir
        .ownership_gate_probe()
        .set(gate_blocked.clone())
        .expect("arming the per-instance gate probe must succeed exactly once");

    // DROP USER alice as System: the ownership check passes (alice owns
    // nothing YET) and the handler parks inside the port's `drop_user`,
    // holding the ownership gate EXCLUSIVE.
    let mut drop_batch = Batch::new();
    drop_batch.id(1);
    drop_batch.drop_user(
        "du",
        ddl::drop_user("alice")
            .hmac("test")
            .build()
            .expect("build op"),
    );
    let drop_req = drop_batch.try_build().expect("batch request encoding");
    let dropper = tokio::spawn({
        let shamir = shamir.clone();
        async move { shamir.execute("testdb", &drop_req).await }
    });

    // Deterministic gate: the handler is parked at the pause point — the
    // ownership check has run, the drop has NOT committed.
    entered_rx
        .recv()
        .await
        .expect("drop_user must reach the port");

    // Concurrent statement INSIDE the window: CREATE TABLE as alice. The
    // future is pinned HERE, not spawned, so it can be polled deterministically
    // while the drop is parked.
    let mut create_batch = Batch::new();
    create_batch.id(2);
    create_batch.create_table("ct", ddl::create_table("orphan"));
    let create_req = create_batch.try_build().expect("batch request encoding");
    let creator_fut = {
        let shamir = shamir.clone();
        async move {
            shamir
                .execute_as(Actor::User(alice), "testdb", &create_req)
                .await
        }
    };
    tokio::pin!(creator_fut);

    // Deterministic gate-boundary proof: keep polling the create while the
    // drop is parked. Either the probe fires (the create's SHARED gate
    // acquisition is genuinely suspended behind the EXCLUSIVE holder) or the
    // create completes INSIDE the parked window — a defect this must catch
    // immediately.
    let create_blocked_at_gate = std::future::poll_fn(|cx| {
        if let std::task::Poll::Ready(res) = creator_fut.as_mut().poll(cx) {
            panic!(
                "defect: the CREATE TABLE completed while the drop was parked \
                     at the exclusive gate — expected outcome: {res:?}"
            );
        }
        std::task::Poll::<()>::Pending
    });
    tokio::select! {
        _ = gate_blocked.notified() => {
            // The create is deterministically parked at the ownership gate.
        }
        _ = create_blocked_at_gate => unreachable!("early completion panics above"),
    }

    // Release the drop; `Notify::notify_one` stores a permit even if the
    // waiter has not suspended yet, so this cannot be lost.
    gate.notify_one();
    let drop_outcome = dropper.await.expect("drop task must not panic");
    drop_outcome.expect(
        "defect: DROP USER was refused even though it held the ownership gate \
                 exclusive across the whole owned-objects check and port drop",
    );
    assert_eq!(
        drop_calls.load(Ordering::SeqCst),
        1,
        "the exact-name drop must reach the port exactly once"
    );

    // Required outcome 2: the create must be REFUSED with the owner-liveness
    // message. The admin create-table handler maps the inner `DbError` to an
    // UNTYPED `QueryError` (`code: None` — `admin_table_index.rs`'s `err`
    // closure), so the code must be `None`, not `Some("validation")`.
    let refusal = creator_fut.await.expect_err(
        "defect: the drop committed but the concurrent CREATE TABLE as the \
                     dropped principal still succeeded — the owner-stamping create is \
                     not serialised against the drop",
    );
    assert_eq!(
        refusal.code(),
        None,
        "the admin create-table handler strips the error code; the refusal \
         must be an untyped QueryError, got: {refusal}"
    );
    assert!(
        refusal.to_string().contains("no longer exists"),
        "the create refusal must name the dropped owner, got: {refusal}"
    );

    // Required outcome 3: the catalogue must contain NO row for the table
    // the concurrent create attempted — checked directly against the system
    // store, not inferred from the meta read-back default.
    let row = shamir
        .system_store()
        .load_table_record("testdb", "main", "orphan")
        .await
        .expect("reading the table catalogue row must not error");
    assert!(
        row.is_none(),
        "defect: DROP USER alice succeeded while a table created during the \
         check→drop window left a catalogue row behind — the ownership \
         check and the owner-stamping create are not serialised"
    );
}

#[tokio::test]
async fn drop_user_alternate_spelling_resolves_once_under_the_ownership_gate() {
    let dropped = DroppedDirectory::default();
    let name_resolutions = Arc::new(AtomicUsize::new(0));
    let resolved_under_gate = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let drop_calls = Arc::new(AtomicUsize::new(0));
    let drop_gate = Arc::new(tokio::sync::Notify::new());
    drop_gate.notify_one();
    let shamir = ShamirDb::init_memory().await.unwrap();
    let ownership_gate = Arc::clone(shamir.ownership_gate());
    let shamir = shamir
        .with_principal_resolver(Arc::new(CountingResolver {
            dropped: dropped.clone(),
            ownership_gate,
            name_resolutions: name_resolutions.clone(),
            resolved_under_gate: resolved_under_gate.clone(),
        }))
        .with_user_admin_port(Arc::new(GatedDropPort {
            entered: tokio::sync::mpsc::unbounded_channel().0,
            gate: drop_gate,
            dropped: dropped.clone(),
            victim: principal64_from_username("alice"),
            calls: drop_calls.clone(),
        }));
    shamir.create_db("testdb").await.expect("create_db");
    let repo_config =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("items"));
    shamir.add_repo("testdb", repo_config).await.unwrap();

    let mut batch = Batch::new();
    batch.id(1);
    batch.drop_user(
        "du",
        ddl::drop_user("ALICE")
            .hmac("test")
            .build()
            .expect("build op"),
    );
    let request = batch.try_build().expect("batch request encoding");
    shamir
        .execute("testdb", &request)
        .await
        .expect_err("DROP USER requires exact stored spelling");
    assert_eq!(
        name_resolutions.load(Ordering::SeqCst),
        1,
        "alternate lookup must resolve once while the ownership gate is held"
    );
    assert!(
        resolved_under_gate.load(Ordering::SeqCst),
        "the resolver must observe the ownership gate held during lookup"
    );
    assert_eq!(drop_calls.load(Ordering::SeqCst), 0);
}

/// Administrator recovery control (task #2630 coverage): a table whose
/// persisted owner is a STALE principal is recoverable by an administrator.
#[tokio::test]
async fn admin_recovery_chown_reassigns_a_stale_table_owner_to_a_live_principal() {
    let dropped = DroppedDirectory::default();
    let alice = principal64_from_username("alice");
    let bob = principal64_from_username("bob");
    let shamir = ShamirDb::init_memory()
        .await
        .unwrap()
        .with_principal_resolver(Arc::new(RaceResolver {
            dropped: dropped.clone(),
        }));
    shamir.create_db("testdb").await.expect("create_db");
    let repo_config =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("items"));
    shamir.add_repo("testdb", repo_config).await.unwrap();

    // Open the database/store ancestors (mirrors the race fixture above).
    let open = ResourceMeta::open();
    shamir
        .set_resource_meta(&ResourcePath::database("testdb"), &open)
        .await
        .unwrap();
    shamir
        .set_resource_meta(&ResourcePath::store("testdb", "main"), &open)
        .await
        .unwrap();

    // Fixture: stamp the table with the STALE owner via the system fixture
    // API, then prove the stale state actually persisted before recovery.
    let table_path = ResourcePath::table("testdb", "main", "items");
    shamir
        .set_resource_meta(
            &table_path,
            &ResourceMeta::owned_enforced(Actor::User(alice)),
        )
        .await
        .unwrap();
    let stale_meta = shamir.resource_meta(&table_path).await.unwrap();
    assert_eq!(
        stale_meta.owner,
        Actor::User(alice),
        "fixture precondition: the table must carry the stale alice owner \
         before the recovery chown runs"
    );

    // Mark alice REMOVED from the directory BEFORE the recovery chown: the
    // stale owner must genuinely no longer resolve when the chown runs.
    dropped.drop_principal(alice);
    let resolver = shamir
        .principal_resolver()
        .expect("the fixture resolver must be installed")
        .clone();
    assert!(
        resolver.resolve(alice).is_none(),
        "fixture precondition: alice must no longer resolve once dropped"
    );
    assert!(
        resolver.resolve(bob).is_some(),
        "fixture precondition: bob must still resolve"
    );

    // Recovery: REAL chown as System, to the LIVE bob.
    let mut batch = Batch::new();
    batch.id(1);
    batch.chown(
        "rc",
        ddl::chown(ddl::res::table("testdb", "main", "items"), bob)
            .hmac("test")
            .build()
            .expect("build op"),
    );
    let req = batch.try_build().expect("batch request encoding");
    shamir.execute("testdb", &req).await.expect(
        "defect: the administrator recovery chown to a live \
                 principal must succeed",
    );

    // Persisted-owner verification, straight from the system store.
    let meta = shamir.resource_meta(&table_path).await.unwrap();
    assert_eq!(
        meta.owner,
        Actor::User(bob),
        "the recovered owner must read back as the live bob"
    );
    let row = shamir
        .system_store()
        .load_table_record("testdb", "main", "items")
        .await
        .expect("reading the table catalogue row must not error")
        .expect("the items row must exist in the system store");
    let persisted_meta = ResourceMeta::from_record(&row);
    assert_eq!(
        persisted_meta.owner,
        Actor::User(bob),
        "the chown must be PERSISTED: the system-store catalogue record's \
         owner field must decode to bob, not the stale alice owner"
    );
}

// ============================================================================
// Internal invariants (task #2630 round-4): Admin principals and group
// creation are covered by the same owner-liveness re-validation. Admin is
// persisted identically to User (`Actor::to_owner_id`), and groups appear
// in `drop user`'s ownership scan — both must be refused instead of
// stamping a dead owner.
// ============================================================================

/// `Actor::Admin(p64)` is owner-liveness-checked exactly like `Actor::User`:
/// a LIVE admin id may create a database under its own id, and an admin id
/// the directory no longer resolves is REFUSED instead of stamping an
/// orphaned owner. RED on the pre-fix code: `ensure_owner_alive` matched
/// only `Actor::User`, so an already-authorized admin creation queued
/// behind a drop stamped a removed principal.
#[tokio::test]
async fn owner_liveness_covers_admin_principals_like_user_principals() {
    let dropped = DroppedDirectory::default();
    let alice = principal64_from_username("alice");
    let shamir = ShamirDb::init_memory()
        .await
        .unwrap()
        .with_principal_resolver(Arc::new(RaceResolver {
            dropped: dropped.clone(),
        }));

    // Positive control: a live admin id stamps its own ownership.
    shamir
        .create_db_as_checked("admin-live", Actor::Admin(alice))
        .await
        .expect("a live admin principal may create a database under its id");
    assert!(
        shamir.get_db("admin-live").is_some(),
        "the positive-control database must exist"
    );

    // The directory entry disappears (a concurrent or prior drop committed);
    // the admin id must now be refused.
    dropped.drop_principal(alice);
    let err = shamir
        .create_db_as_checked("admin-orphan", Actor::Admin(alice))
        .await
        .err()
        .expect(
            "defect: an admin principal the directory no longer resolves \
                     stamped its ownership — Admin is not owner-liveness-checked",
        );
    assert!(
        matches!(err, crate::DbError::Validation(_)),
        "the admin-owner refusal must be the typed liveness validation, got: {err}"
    );
    assert!(
        err.to_string().contains("no longer exists"),
        "the admin-owner refusal must name the dropped owner, got: {err}"
    );
    assert!(
        shamir.get_db("admin-orphan").is_none(),
        "no database row may exist for the refused admin owner"
    );
}

/// Group creation is covered by the same owner-liveness gate: groups are
/// stamped with `actor.to_owner_id()` and counted by `drop user`'s
/// ownership scan (`admin_users_roles.rs::owned_objects`). A live admin id
/// may create a group; a dead one is REFUSED and leaves NO group row.
/// RED on the pre-fix code: `create_group_as` stamped the owner under the
/// `group_id_lock` alone, without the ownership gate or any liveness
/// re-validation.
#[tokio::test]
async fn group_creation_revalidates_owner_liveness_under_the_ownership_gate() {
    let dropped = DroppedDirectory::default();
    let alice = principal64_from_username("alice");
    let shamir = ShamirDb::init_memory()
        .await
        .unwrap()
        .with_principal_resolver(Arc::new(RaceResolver {
            dropped: dropped.clone(),
        }));

    // Positive control: a live admin id creates a group it owns.
    shamir
        .create_group_as("live", &Actor::Admin(alice))
        .await
        .expect("a live admin principal may create a group under its id");

    // The directory entry disappears; group creation must refuse.
    dropped.drop_principal(alice);
    let err = shamir
        .create_group_as("orphan", &Actor::Admin(alice))
        .await
        .expect_err(
            "defect: group creation stamped a principal the directory no \
                     longer resolves — groups are not owner-liveness-checked",
        );
    assert!(
        matches!(err, crate::DbError::Validation(_)),
        "the group-creation refusal must be the typed liveness validation, got: {err}"
    );
    assert!(
        err.to_string().contains("no longer exists"),
        "the group-creation refusal must name the dropped owner, got: {err}"
    );

    // No group row may exist for the refused creation (checked directly in
    // the system store, not inferred from a meta read-back default).
    let groups = shamir
        .system_store()
        .load_groups()
        .await
        .expect("reading groups must not error");
    assert!(
        groups
            .iter()
            .all(|g| g.get("name").and_then(|v| v.as_str()) != Some("orphan")),
        "no group row may exist for the refused owner-stamping creation"
    );
}

/// Group creation queues at the ownership gate exactly like every other
/// owner-stamping create: with an EXCLUSIVE holder parked on the gate, the
/// create's SHARED acquisition suspends (the per-instance probe fires) and
/// the create makes NO progress until the holder releases. A mutation that
/// removes the group create's gate acquisition while keeping the liveness
/// check completes inside the parked window and fails the poll-guard panic.
#[tokio::test]
async fn group_creation_shares_the_ownership_gate_behind_an_exclusive_holder() {
    let dropped = DroppedDirectory::default();
    let alice = principal64_from_username("alice");
    let shamir = ShamirDb::init_memory()
        .await
        .unwrap()
        .with_principal_resolver(Arc::new(RaceResolver {
            dropped: dropped.clone(),
        }));

    // Arm the per-instance gate probe (cfg(test) seam, task #2630).
    let gate_blocked = Arc::new(tokio::sync::Notify::new());
    shamir
        .ownership_gate_probe()
        .set(gate_blocked.clone())
        .expect("arming the per-instance gate probe must succeed exactly once");

    // Park an EXCLUSIVE holder on the gate: signals when held, waits for the
    // test's release, then drops the guard.
    let (held_tx, mut held_rx) = tokio::sync::mpsc::unbounded_channel();
    let release = Arc::new(tokio::sync::Notify::new());
    let holder = tokio::spawn({
        let shamir = shamir.clone();
        let release = release.clone();
        async move {
            let guard = shamir.ownership_gate().write().await;
            let _ = held_tx.send(());
            release.notified().await;
            drop(guard);
        }
    });
    held_rx
        .recv()
        .await
        .expect("the exclusive holder must acquire the gate");

    // Group creation as a LIVE admin principal: only the gate can stop it.
    let create_fut = {
        let shamir = shamir.clone();
        async move { shamir.create_group_as("gated", &Actor::Admin(alice)).await }
    };
    tokio::pin!(create_fut);
    let create_blocked_at_gate = std::future::poll_fn(|cx| {
        if let std::task::Poll::Ready(res) = create_fut.as_mut().poll(cx) {
            panic!(
                "defect: group creation completed while the ownership gate was \
                     held EXCLUSIVE — expected outcome: {res:?}"
            );
        }
        std::task::Poll::<()>::Pending
    });
    tokio::select! {
        _ = gate_blocked.notified() => {
            // The create is deterministically parked at the ownership gate.
        }
        _ = create_blocked_at_gate => unreachable!("early completion panics above"),
    }

    release.notify_one();
    holder
        .await
        .expect("the exclusive-holder task must not panic");
    let gid = create_fut
        .await
        .expect("group creation must succeed once the gate frees");
    let groups = shamir
        .system_store()
        .load_groups()
        .await
        .expect("reading groups must not error");
    assert!(
        groups.iter().any(|g| {
            g.get("name").and_then(|v| v.as_str()) == Some("gated")
                && g.get("group_id").and_then(|v| v.as_u64()) == Some(gid)
        }),
        "the group created after the gate freed must be persisted with its id"
    );
}
