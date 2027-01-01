//! An account has one name, the form a login looks for: both ways of creating
//! one store it (#2854). Role and flag requests resolve alternate login
//! spellings and report the stored name; `DROP USER` requires that exact name.
//! An account an earlier version stored in another form remains addressable by
//! its exact stored name.

use std::future::Future;
use std::sync::Arc;

use shamir_connect::server::admin::UserDirectory;
use shamir_connect::server::argon2_semaphore::Argon2Semaphore;
use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::dispatch::RequestHandler;
use shamir_db::UserAdminPort;
use shamir_query_builder::ddl;
use shamir_query_types::batch::BatchOp;
use shamir_query_types::hmac as canon;
use shamir_query_types::read::{OpSlot, QueryRecord};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::{DbRequest, DbResponse, WireFaultCode};
use shamir_query_types::write::DVal;
use shamir_server::db_handler::ShamirDbHandler;
use shamir_server::ports::DirectoryPorts;
use shamir_server::user_directory::{FjallUserDirectory, ScramDerivationGate};

use crate::user_admin_port_wire::{
    build_handler_with_ports, exec_signed, fast_kdf, fixture_record, root_session, session_key,
};

const PASSWORD: &str = "a long enough password";

/// A signed request of a superuser outside a batch.
async fn send(handler: &ShamirDbHandler, mut request: DbRequest) -> DbResponse {
    let session = root_session();
    let canonical = canon::canonical_db_request(&request).expect("canonical form");
    let tag = canon::compute_tag_hex(&session_key(&session), &canonical);
    match &mut request {
        DbRequest::CreateScramUser { hmac, .. }
        | DbRequest::SetSuperuser { hmac, .. }
        | DbRequest::SetReplicator { hmac, .. } => *hmac = Some(tag),
        other => panic!("not a signed request: {other:?}"),
    }
    let bytes = wire_encode(&request).expect("encode request");
    let reply = handler
        .handle(
            &root_session(),
            &bytes,
            &ConnectionServices::without_push(0),
        )
        .await
        .expect("handle");
    wire_decode(&reply).expect("decode response")
}

/// The two ways to create an account.
#[derive(Debug, Clone, Copy)]
enum Way {
    Batch,
    TopLevel,
}

const WAYS: [Way; 2] = [Way::Batch, Way::TopLevel];

/// The stored name of the reply, or the code of the refusal.
async fn create(
    handler: &ShamirDbHandler,
    way: Way,
    name: &str,
    roles: &[&str],
) -> Result<String, WireFaultCode> {
    let response = match way {
        Way::Batch => {
            let op = ddl::create_user(name, PASSWORD)
                .roles(roles.iter().copied())
                .hmac("")
                .build()
                .expect("build create user");
            exec_signed(handler, op).await
        }
        Way::TopLevel => {
            let request = DbRequest::CreateScramUser {
                name: name.into(),
                password: PASSWORD.into(),
                roles: roles.iter().map(|role| (*role).to_owned()).collect(),
                hmac: None,
            };
            send(handler, request).await
        }
    };
    match response {
        DbResponse::Error { fault } => Err(fault.code),
        DbResponse::UserCreated { name, .. } => Ok(name),
        DbResponse::Batch { response } => {
            let records = &response.results[&OpSlot(0)].records;
            let [QueryRecord::Result(DVal::Array(values), _)] = records.as_slice() else {
                panic!("unexpected reply {records:?}");
            };
            let [DVal::String(name)] = values.as_slice() else {
                panic!("unexpected reply {values:?}");
            };
            Ok(name.clone())
        }
        other => panic!("unexpected response {other:?}"),
    }
}

/// Red before: `create_user` stored `Alice`, which no login finds, and beside
/// it `alice`; a taken name answered `invalid_request` there.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_account_is_stored_under_the_name_a_login_uses() {
    let (handler, user_dir, _db) = build_handler_with_ports().await;
    for (way, name, stored) in [
        (Way::Batch, "Alice", "alice"),
        (Way::TopLevel, "Bob", "bob"),
    ] {
        assert_eq!(
            create(&handler, way, name, &[]).await.as_deref(),
            Ok(stored)
        );
        assert!(user_dir.user_id(stored).is_some(), "{stored}");
        assert_eq!(user_dir.user_id(name), None, "{name}");
    }

    for way in WAYS {
        for taken in ["alice", "ALICE", "bob", "Bob"] {
            assert_eq!(
                create(&handler, way, taken, &[]).await,
                Err(WireFaultCode::UserExists),
                "{way:?} {taken}"
            );
        }
        assert_eq!(
            create(&handler, way, "two words", &[]).await,
            Err(WireFaultCode::InvalidUsername),
            "{way:?}"
        );
    }
}

/// The flush comes after the commit: the answer must not say that nothing was
/// stored. Red before: `invalid_request`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_flush_of_a_new_account_is_no_refusal() {
    let (handler, user_dir, _db) = build_handler_with_ports().await;
    for (way, name) in [(Way::Batch, "alice"), (Way::TopLevel, "bob")] {
        user_dir.inject_persist_fault(true);
        let answer = create(&handler, way, name, &["reader"]).await;
        user_dir.inject_persist_fault(false);

        assert_eq!(answer, Err(WireFaultCode::Internal), "{way:?}");
        assert_eq!(
            user_dir.lookup_roles(name).expect("roles"),
            Some(vec!["reader".to_owned()]),
            "{way:?}: the account is there, whole"
        );
        assert_eq!(
            create(&handler, way, name, &["reader"]).await,
            Err(WireFaultCode::UserExists),
            "{way:?}"
        );
    }
}

fn grant(role: &str, user: &str) -> BatchOp {
    ddl::grant_role(role, user)
        .hmac("")
        .build()
        .expect("build grant role")
}

fn drop_user(name: &str) -> BatchOp {
    ddl::drop_user(name)
        .hmac("")
        .build()
        .expect("build drop user")
}

fn batch_values(response: DbResponse, description: &str) -> Vec<DVal> {
    let DbResponse::Batch { response } = response else {
        panic!("{description} should return a batch reply, got {response:?}");
    };
    match response.results[&OpSlot(0)].records.as_slice() {
        [QueryRecord::Result(DVal::Array(values), _)] => values.clone(),
        records => panic!("unexpected {description} reply: {records:?}"),
    }
}

/// Role and flag requests resolve alternate spellings, but `DROP USER` does
/// not let an alias delete a common-form account. Exact stored spelling works.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn roles_and_flags_resolve_aliases_but_drop_requires_exact_stored_name() {
    let (handler, user_dir, _db) = build_handler_with_ports().await;
    let mut ids = Vec::new();
    for name in ["carol", "dave"] {
        let id = user_dir
            .insert(name.to_owned(), fixture_record())
            .expect("insert");
        ids.push(id);
    }
    user_dir.set_superuser("dave", true, 1).expect("superuser");
    let carol = || user_dir.state_by_user_id(&ids[0]);

    let granted = exec_signed(&handler, grant("analyst", "Carol")).await;
    assert_eq!(
        batch_values(granted, "grant role"),
        [DVal::String("analyst".into()), DVal::String("carol".into())]
    );
    assert_eq!(carol().expect("carol").roles, ["analyst"]);
    let revoked = ddl::revoke_role("analyst", "CAROL").hmac("").build();
    let revoked = exec_signed(&handler, revoked.expect("build revoke role")).await;
    assert_eq!(
        batch_values(revoked, "revoke role"),
        [DVal::String("analyst".into()), DVal::String("carol".into())]
    );
    assert!(carol().expect("carol").roles.is_empty());

    let flags = [
        DbRequest::SetSuperuser {
            user: "Carol".into(),
            on: true,
            hmac: None,
        },
        DbRequest::SetReplicator {
            user: "Carol".into(),
            on: true,
            hmac: None,
        },
    ];
    let superuser_response = send(&handler, flags[0].clone()).await;
    assert!(
        matches!(superuser_response, DbResponse::SuperuserSet { ref user, .. } if user == "carol")
    );
    let replicator_response = send(&handler, flags[1].clone()).await;
    assert!(
        matches!(replicator_response, DbResponse::ReplicatorSet { ref user, .. } if user == "carol")
    );
    let state = carol().expect("carol");
    assert!(state.superuser && state.replicator);

    let alias_drop = exec_signed(&handler, drop_user("Carol")).await;
    assert!(
        matches!(&alias_drop, DbResponse::Error { fault } if fault.code == WireFaultCode::NotFound),
        "DROP USER must refuse an alternate spelling instead of removing `carol`: {alias_drop:?}"
    );
    assert!(carol().is_some(), "the alias drop must leave carol intact");

    let dropped = exec_signed(&handler, drop_user("carol")).await;
    assert_eq!(
        batch_values(dropped, "drop exact stored carol name"),
        [DVal::String("carol".into()), DVal::Bool(true)]
    );
    assert!(carol().is_none());
}

/// An earlier version stored `Bob` as it was sent. Nobody can log in to it, but
/// it can be found and dropped by that name, also beside a `bob`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_account_stored_in_another_form_is_found_by_its_exact_name() {
    let (handler, user_dir, _db) = build_handler_with_ports().await;
    let old = user_dir
        .insert("Bob".to_owned(), fixture_record())
        .expect("insert");

    let granted = exec_signed(&handler, grant("analyst", "Bob")).await;
    assert_eq!(
        batch_values(granted, "grant role to exact legacy name"),
        [DVal::String("analyst".into()), DVal::String("Bob".into())]
    );
    assert_eq!(
        user_dir.state_by_user_id(&old).expect("Bob").roles,
        ["analyst"]
    );
    assert_eq!(
        create(&handler, Way::Batch, "Bob", &[]).await.as_deref(),
        Ok("bob"),
        "the name a login uses is free"
    );

    let dropped = exec_signed(&handler, drop_user("Bob")).await;
    assert_eq!(
        batch_values(dropped, "drop exact legacy name"),
        [DVal::String("Bob".into()), DVal::Bool(true)]
    );
    assert!(user_dir.state_by_user_id(&old).is_none());

    let common_id = user_dir
        .user_id("bob")
        .expect("the common-form account remains");

    let repeated = exec_signed(
        &handler,
        ddl::drop_user("Bob")
            .hmac("")
            .build()
            .expect("build repeated drop"),
    )
    .await;
    assert!(
        matches!(&repeated, DbResponse::Error { fault } if fault.code == WireFaultCode::NotFound),
        "a repeated drop of the removed legacy name must not remove `bob`: {repeated:?}"
    );
    assert!(user_dir.state_by_user_id(&common_id).is_some());

    let no_op = exec_signed(
        &handler,
        ddl::drop_user("Bob")
            .if_exists()
            .hmac("")
            .build()
            .expect("build idempotent repeated drop"),
    )
    .await;
    assert_eq!(
        batch_values(no_op, "IF EXISTS repeated legacy drop"),
        [DVal::String("Bob".into()), DVal::Bool(false)]
    );
    assert!(user_dir.state_by_user_id(&common_id).is_some());
}

/// `create` derives the password on the only blocking thread; its write has to
/// wait for that thread too. A write on the async worker would be done with the
/// second poll.
async fn write_waits_for_a_blocking_thread(create: impl Future) {
    let mut create = Box::pin(create);
    assert!(futures_util::poll!(create.as_mut()).is_pending());
    let (derived, running) = tokio::sync::oneshot::channel();
    let (release, parked) = std::sync::mpsc::channel::<()>();
    let blocker = tokio::task::spawn_blocking(move || {
        let _ = derived.send(());
        parked.recv()
    });
    running
        .await
        .expect("the thread is free after the derivation");
    assert!(futures_util::poll!(create.as_mut()).is_pending());
    release.send(()).expect("release");
    create.await;
    blocker.await.expect("blocker").expect("released");
}

#[test]
fn a_new_account_is_written_on_a_blocking_thread() {
    let setup = tokio::runtime::Runtime::new().expect("runtime");
    let (handler, handler_dir, _db) = setup.block_on(build_handler_with_ports());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(1)
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let user_dir = FjallUserDirectory::open(tmp.path().join("users")).expect("directory");
        let user_dir = Arc::new(user_dir);
        let semaphore = Arc::new(Argon2Semaphore::with_capacity(1));
        let port = DirectoryPorts::new(
            Arc::clone(&user_dir),
            fast_kdf(),
            Arc::new(ScramDerivationGate::new(semaphore)),
        );
        write_waits_for_a_blocking_thread(port.create_user("alice", PASSWORD, Vec::new(), None))
            .await;
        assert!(user_dir.user_id("alice").is_some());

        write_waits_for_a_blocking_thread(create(&handler, Way::TopLevel, "bob", &[])).await;
        assert!(handler_dir.user_id("bob").is_some());
    });
}
