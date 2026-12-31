use std::sync::Arc;

use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::common::scram::DerivedKeys;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::admin::UserDirectory as _;
use shamir_connect::server::session::{Session, SessionPermissions};
use shamir_query_types::wire::DbResponse;
use shamir_server_security::user_directory::ScramDerivationGate;
use tempfile::TempDir;

use crate::engine::db_handler::handlers::admin::{set_replicator, set_superuser, AdminGlue};
use crate::user_directory::FjallUserDirectory;

fn fixture() -> (TempDir, Arc<FjallUserDirectory>, AdminGlue, [u8; 16]) {
    let temp = TempDir::new().expect("tempdir");
    let directory =
        Arc::new(FjallUserDirectory::open(temp.path().join("users")).expect("directory"));
    let kdf = KdfParams::DEFAULT;
    let keys = DerivedKeys::derive(b"password", &[7; 16], &kdf).expect("SCRAM derivation");
    let id = directory
        .insert(
            "alice".to_owned(),
            shamir_connect::server::user_record::UserRecord {
                salt: [7; 16],
                stored_key: keys.stored_key,
                server_key: keys.server_key,
                kdf_params: kdf,
                tickets_invalid_before_ns: 0,
            },
        )
        .expect("insert account");
    let gate = Arc::new(ScramDerivationGate::new(Arc::new(
        shamir_connect::server::argon2_semaphore::Argon2Semaphore::with_capacity(1),
    )));
    let admin = AdminGlue {
        user_dir: directory.clone(),
        kdf,
        tables_registry: None,
        derivation_gate: gate,
    };
    (temp, directory, admin, id)
}

fn session() -> Session {
    let mut session = Session::new(
        [99; 16],
        "root".to_owned(),
        SessionPermissions::new(true, false, Vec::new()),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [1; 32],
        1,
    );
    session.session_id = [2; 32];
    session
}

#[tokio::test]
async fn legacy_account_set_flags_reply_with_its_exact_stored_name() {
    let (_temp, directory, admin, _) = fixture();
    let session = session();
    directory
        .insert("Alice".to_owned(), test_record())
        .expect("insert legacy casing alongside `alice`");
    let canonical = shamir_query_types::hmac::canonical_db_request(
        &shamir_query_types::wire::DbRequest::SetSuperuser {
            user: "Alice".into(),
            on: true,
            hmac: None,
        },
    )
    .expect("canonical superuser request");
    let tag = shamir_query_types::hmac::compute_tag_hex(&session.hmac_key(), &canonical);
    assert!(matches!(
        set_superuser(
            Some(&admin),
            &session,
            None,
            "Alice".into(),
            true,
            Some(tag),
            Some(canonical),
        )
        .await,
        DbResponse::SuperuserSet { user, on: true } if user == "Alice"
    ));

    let canonical = shamir_query_types::hmac::canonical_db_request(
        &shamir_query_types::wire::DbRequest::SetReplicator {
            user: "Alice".into(),
            on: true,
            hmac: None,
        },
    )
    .expect("canonical replicator request");
    let tag = shamir_query_types::hmac::compute_tag_hex(&session.hmac_key(), &canonical);
    assert!(matches!(
        set_replicator(
            Some(&admin),
            &session,
            None,
            "Alice".into(),
            true,
            Some(tag),
            Some(canonical),
        )
        .await,
        DbResponse::ReplicatorSet { user, on: true } if user == "Alice"
    ));
    let stored = directory.user_id("Alice").expect("Alice account");
    let state = directory.state_by_user_id(&stored).expect("state remains");
    assert!(state.superuser && state.replicator);
}

#[test]
fn exact_legacy_name_wins_before_common_form() {
    let (_temp, directory, _admin, _) = fixture();
    directory
        .insert("Alice".to_owned(), test_record())
        .expect("insert legacy");
    assert_eq!(
        directory.stored_name("Alice").unwrap().as_deref(),
        Some("Alice")
    );
    let stored = directory.stored_name("Alice").unwrap().unwrap();
    assert_eq!(stored, "Alice");
    let user_id = directory.user_id(&stored).expect("legacy account ID");
    assert_eq!(
        directory.state_by_user_id(&user_id).unwrap().username,
        "Alice"
    );
}

#[test]
fn common_form_name_lookup_chooses_stored_common_account() {
    let (_temp, directory, _admin, common) = fixture();
    let stored = directory
        .stored_name("ALICE")
        .expect("common-form lookup succeeds")
        .expect("common account resolves");
    assert_eq!(stored, "alice");
    let user_id = directory.user_id(&stored).expect("common account ID");
    let state = directory
        .state_by_user_id(&user_id)
        .expect("common account state");
    assert_eq!(state.username, stored);
    assert_eq!(user_id, common);
}

fn test_record() -> shamir_connect::server::user_record::UserRecord {
    let keys = DerivedKeys::derive(b"password", &[8; 16], &KdfParams::DEFAULT).expect("derive");
    shamir_connect::server::user_record::UserRecord {
        salt: [8; 16],
        stored_key: keys.stored_key,
        server_key: keys.server_key,
        kdf_params: KdfParams::DEFAULT,
        tickets_invalid_before_ns: 0,
    }
}
