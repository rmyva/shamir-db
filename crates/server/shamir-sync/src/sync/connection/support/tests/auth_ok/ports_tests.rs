use std::sync::Arc;

use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::common::scram::DerivedKeys;
use shamir_connect::server::admin::UserDirectory as _;
use shamir_connect::server::argon2_semaphore::Argon2Semaphore;
use shamir_db::PrincipalResolver as _;
use shamir_server_security::user_directory::ScramDerivationGate;
use tempfile::TempDir;

use crate::user_directory::FjallUserDirectory;

use super::DirectoryPorts;

fn make_ports(dir: Arc<FjallUserDirectory>) -> DirectoryPorts {
    DirectoryPorts::new(
        dir,
        KdfParams::DEFAULT,
        Arc::new(ScramDerivationGate::new(Arc::new(
            Argon2Semaphore::with_capacity(1),
        ))),
    )
}

fn record() -> shamir_connect::server::user_record::UserRecord {
    let keys = DerivedKeys::derive(b"password", &[4; 16], &KdfParams::DEFAULT).expect("derive");
    shamir_connect::server::user_record::UserRecord {
        salt: [4; 16],
        stored_key: keys.stored_key,
        server_key: keys.server_key,
        kdf_params: KdfParams::DEFAULT,
        tickets_invalid_before_ns: 0,
    }
}

#[test]
fn name_resolution_checks_the_lookup_state_username() {
    let temp = TempDir::new().expect("tempdir");
    let dir = Arc::new(FjallUserDirectory::open(temp.path().join("users")).expect("directory"));
    dir.insert("Alice".to_owned(), record())
        .expect("insert legacy");
    let ports = make_ports(dir);
    let resolved = ports
        .resolve_by_name("Alice")
        .expect("resolved exact legacy account");
    assert_eq!(resolved.name, "Alice");
}

#[test]
fn name_resolution_rejects_a_damaged_index_name_mismatch() {
    let temp = TempDir::new().expect("tempdir");
    let dir = FjallUserDirectory::open(temp.path().join("users")).expect("directory");
    let alice = dir
        .insert("Alice".to_owned(), record())
        .expect("insert Alice");
    dir.insert("Bob".to_owned(), record()).expect("insert Bob");

    // A damaged reverse index could pair Alice's stored name and ID with
    // another user's state. Exercise the same guard used by resolve_by_name.
    let mismatched_state = dir
        .state_by_user_id(&dir.user_id("Bob").expect("Bob user ID"))
        .expect("Bob state");
    assert!(super::principal_if_name_matches("Alice", alice, mismatched_state).is_none());
}

#[tokio::test]
async fn drop_port_removes_only_the_exact_resolved_stored_name() {
    let temp = TempDir::new().expect("tempdir");
    let dir = Arc::new(FjallUserDirectory::open(temp.path().join("users")).expect("directory"));
    let old = dir
        .insert("Bob".to_owned(), record())
        .expect("insert legacy");
    let common = dir
        .insert("bob".to_owned(), record())
        .expect("insert common");
    let ports = make_ports(dir.clone());
    assert!(shamir_db::UserAdminPort::drop_user(&ports, "Bob")
        .await
        .unwrap());
    assert!(dir.state_by_user_id(&old).is_none());
    assert!(dir.state_by_user_id(&common).is_some());
    assert_eq!(
        shamir_db::UserAdminPort::drop_user(&ports, "BOB")
            .await
            .unwrap_err()
            .kind(),
        shamir_db::PortErrorKind::UserNotFound
    );
    assert!(dir.state_by_user_id(&common).is_some());
}
