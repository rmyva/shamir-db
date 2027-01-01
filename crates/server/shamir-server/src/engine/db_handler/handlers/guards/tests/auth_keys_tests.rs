//! Tests for the four key-administration wire operations.

use std::sync::Arc;
use std::time::Duration;

use shamir_connect::common::credential::{
    build_auth_key_enrollment_transcript, HolderSigner, UserPublicKey,
};
use shamir_connect::common::crypto::{sha256, Ed25519Keypair};
use shamir_connect::common::handle::SessionIdentity;
use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::common::scram::DerivedKeys;
use shamir_connect::common::time::{ns, UnixNanos};
use shamir_connect::common::transcript::SessionBindingProfile;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::admin::UserDirectory;
use shamir_connect::server::argon2_semaphore::Argon2Semaphore;
use shamir_connect::server::family::snapshot::NewFamily;
use shamir_connect::server::family::store::SessionFamilyStore;
use shamir_connect::server::rotation::ServerIdentityState;
use shamir_connect::server::session::{Session, SessionPermissions, SessionStore};
use shamir_connect::server::user_record::UserRecord;
use shamir_query_types::auth::auth_key::AuthKeyAlgorithm;
use shamir_query_types::wire::{DbResponse, WireFaultCode};
use shamir_server_security::auth_keys::auth_key_fingerprint;
use shamir_server_security::user_directory::ScramDerivationGate;
use tempfile::TempDir;
use zeroize::Zeroizing;

use super::super::super::admin::AdminGlue;
use super::super::auth_key_challenges::AuthKeyEnrollmentChallenges;
use super::super::auth_keys::{
    add_auth_key, begin_enrollment, list_auth_keys, revoke_auth_key, KeyAdminContext,
};
use super::super::identity_admin::SessionCut;
use crate::cursor_registry::CursorRegistry;
use crate::tx_registry::TxRegistry;
use crate::user_directory::FjallUserDirectory;

fn test_kdf() -> KdfParams {
    KdfParams {
        memory_kb: 19_456,
        time: 2,
        parallelism: 1,
        argon2_version: 0x13,
    }
}

struct Env {
    _tmp: TempDir,
    user_dir: Arc<FjallUserDirectory>,
    admin: AdminGlue,
    challenges: AuthKeyEnrollmentChallenges,
    identity: Arc<ServerIdentityState>,
    now: u64,
}

fn open_env() -> Env {
    let tmp = TempDir::new().expect("tempdir");
    let user_dir =
        Arc::new(FjallUserDirectory::open(tmp.path().join("users")).expect("open user directory"));
    let kdf = test_kdf();
    let derived = DerivedKeys::derive(b"pw", &[0x42; 16], &kdf).expect("derive scram keys");
    let _alice_id = user_dir
        .insert_with_scope(
            "alice".to_string(),
            UserRecord {
                salt: [0x42; 16],
                stored_key: derived.stored_key,
                server_key: derived.server_key,
                kdf_params: kdf,
                tickets_invalid_before_ns: 0,
            },
            None,
        )
        .expect("insert alice");
    let admin = AdminGlue {
        user_dir: Arc::clone(&user_dir),
        kdf,
        tables_registry: None,
        derivation_gate: Arc::new(ScramDerivationGate::new(Arc::new(
            Argon2Semaphore::with_capacity(1),
        ))),
    };
    let challenges = AuthKeyEnrollmentChallenges::new();
    let identity = Arc::new(ServerIdentityState::from_material(&[9; 32], None, None, 0));
    challenges.bind_server_identity(Arc::clone(&identity));
    Env {
        _tmp: tmp,
        user_dir,
        admin,
        challenges,
        identity,
        now: UnixNanos::try_now().expect("clock").0,
    }
}

/// Insert a second user; returns their directory id.
fn insert_bob(env: &Env) -> [u8; 16] {
    insert_named_user(env, "bob", 0x43)
}

fn insert_named_user(env: &Env, username: &str, salt: u8) -> [u8; 16] {
    let kdf = test_kdf();
    let derived = DerivedKeys::derive(b"pw", &[salt; 16], &kdf).expect("derive");
    env.user_dir
        .insert_with_scope(
            username.to_string(),
            UserRecord {
                salt: [salt; 16],
                stored_key: derived.stored_key,
                server_key: derived.server_key,
                kdf_params: kdf,
                tickets_invalid_before_ns: 0,
            },
            None,
        )
        .expect("insert named user")
}

/// Fresh native (Tcp + TlsExporter) session for `user_id` created `now`.
fn fresh_session(env: &Env, user_id: [u8; 16], username: &str, superuser: bool) -> Session {
    let mut session = Session::new(
        user_id,
        username.to_string(),
        SessionPermissions::new(superuser, false, vec![]),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0; 32],
        env.now,
    );
    session.session_id = [0xAA; 32];
    session
}

fn ctx<'a>(env: &'a Env, session: &'a Session) -> KeyAdminContext<'a> {
    KeyAdminContext {
        admin: Some(&env.admin),
        session,
        challenges: &env.challenges,
    }
}

/// Stores fenced to the env's directory, as the server boot path wires them.
fn watched_cut(env: &Env) -> SessionCut {
    let cut = SessionCut {
        session_store: Some(Arc::new(SessionStore::new())),
        family_store: Some(Arc::new(SessionFamilyStore::new())),
        tx_registry: Arc::new(TxRegistry::new()),
        cursor_registry: Arc::new(CursorRegistry::new()),
        rest_control: Arc::default(),
    };
    cut.watch(&env.user_dir);
    cut
}

/// A family of `user_id` for the credential `credential_id` (empty: password)
/// with its session row, as a login leaves them.
fn live_session(env: &Env, cut: &SessionCut, user_id: [u8; 16], credential_id: &str) -> [u8; 32] {
    let epoch = env
        .user_dir
        .state_by_user_id(&user_id)
        .expect("state")
        .credential_epoch;
    let opened = cut
        .family_store
        .as_ref()
        .expect("families")
        .open_family(
            NewFamily {
                user_id,
                credential_id: credential_id.to_string(),
                credential_epoch: epoch,
                audience: "shamir-db".to_string(),
                origin: None,
                binding: SessionBindingProfile::new(
                    "tcp".to_string(),
                    TransportKind::Tcp,
                    BindingMode::TlsExporter,
                    [0; 32],
                ),
                holder: HolderSigner::Mac(Zeroizing::new([0x5c; 32])).verifying(),
            },
            env.now,
        )
        .expect("open family");
    let sid = *opened.internal_identity.as_bytes();
    cut.session_store
        .as_ref()
        .expect("sessions")
        .insert(sid, fresh_session(env, user_id, "alice", false));
    sid
}

/// Whether both the row and the family of `sid` are still there.
fn is_live(cut: &SessionCut, sid: &[u8; 32]) -> bool {
    let row = cut.session_store.as_ref().expect("sessions").peek(sid);
    let family = cut
        .family_store
        .as_ref()
        .expect("families")
        .snapshot_of(&SessionIdentity::from_bytes(*sid));
    assert_eq!(
        row.is_some(),
        family.is_some(),
        "row and family go together"
    );
    row.is_some()
}

/// Enroll the key of `seed` for alice over the wire operations.
async fn enroll(env: &Env, session: &Session, seed: u8) -> String {
    let keypair = Ed25519Keypair::from_seed(&[seed; 32]);
    let (challenge_id, message) = begin_for(env, session, &keypair);
    let signature = keypair.sign(&message).to_vec();
    let DbResponse::AuthKeyAdded { user, key, .. } = add_auth_key(
        ctx(env, session),
        None,
        None,
        challenge_id,
        keypair.public_bytes().to_vec(),
        signature,
    )
    .await
    else {
        panic!("expected AuthKeyAdded");
    };
    assert_eq!(user.as_deref(), Some("alice"));
    key.kid
}

fn fault_code_of(response: DbResponse) -> WireFaultCode {
    let DbResponse::Error { fault } = response else {
        panic!("expected an Error response");
    };
    fault.code
}

/// Builds a wrong enrollment signature from the server pin, the key and the challenge.
type Forgery = fn(&[u8; 32], &Ed25519Keypair, &Begun) -> Vec<u8>;

/// One issued challenge of `session`'s own account.
struct Begun {
    challenge_id: String,
    nonce: [u8; 32],
    expires_at_ns: u64,
}

fn begin_challenge(env: &Env, session: &Session, keypair: &Ed25519Keypair) -> Begun {
    let public_key = keypair.public_bytes().to_vec();
    let response = begin_enrollment(
        ctx(env, session),
        None,
        AuthKeyAlgorithm::Ed25519,
        public_key,
        "laptop".to_string(),
    );
    let DbResponse::AuthKeyEnrollmentChallenge {
        user,
        challenge_id,
        nonce,
        expires_at_ns,
    } = response
    else {
        panic!("expected an enrollment challenge");
    };
    assert_eq!(user.as_deref(), Some("alice"));
    Begun {
        challenge_id,
        nonce: nonce.try_into().expect("32-byte nonce"),
        expires_at_ns,
    }
}

/// The transcript an honest client signs for `begun`.
fn transcript(
    server_key: &[u8; 32],
    account: &str,
    keypair: &Ed25519Keypair,
    begun: &Begun,
) -> Vec<u8> {
    build_auth_key_enrollment_transcript(
        &sha256(server_key),
        account,
        &UserPublicKey::from_bytes(keypair.public_bytes()),
        &begun.challenge_id,
        &begun.nonce,
        begun.expires_at_ns,
    )
}

/// Begin an enrollment for `session`'s own account and return
/// (challenge_id, bytes to sign).
fn begin_for(env: &Env, session: &Session, keypair: &Ed25519Keypair) -> (String, Vec<u8>) {
    let begun = begin_challenge(env, session, keypair);
    let message = transcript(
        &env.identity.current_pub(),
        &session.username,
        keypair,
        &begun,
    );
    (begun.challenge_id, message)
}

#[test]
fn list_is_empty_for_a_fresh_account() {
    let env = open_env();
    let alice_id = env.user_dir.user_id("alice").expect("alice resolves");
    let session = fresh_session(&env, alice_id, "alice", false);
    let DbResponse::AuthKeysListed { user, keys } = list_auth_keys(ctx(&env, &session), None)
    else {
        panic!("expected AuthKeysListed");
    };
    assert_eq!(user.as_deref(), Some("alice"));
    assert!(keys.is_empty());
}

#[test]
fn non_superuser_cannot_list_another_user() {
    let env = open_env();
    let alice_id = env.user_dir.user_id("alice").expect("alice resolves");
    insert_bob(&env);
    let session = fresh_session(&env, alice_id, "alice", false);
    assert_eq!(
        fault_code_of(list_auth_keys(ctx(&env, &session), Some("bob".to_string()))),
        WireFaultCode::PermissionDenied,
        "existence probe must be refused before the directory lookup"
    );
}

#[test]
fn superuser_can_list_another_user_and_unknown_is_not_found() {
    let env = open_env();
    let alice_id = env.user_dir.user_id("alice").expect("alice resolves");
    insert_named_user(&env, "bobby", 0x44);
    let session = fresh_session(&env, alice_id, "alice", true);
    let DbResponse::AuthKeysListed { user, keys } =
        list_auth_keys(ctx(&env, &session), Some("BOBBY".to_string()))
    else {
        panic!("expected AuthKeysListed");
    };
    assert_eq!(user.as_deref(), Some("bobby"));
    assert!(keys.is_empty());
    assert_eq!(
        fault_code_of(list_auth_keys(
            ctx(&env, &session),
            Some("carol".to_string())
        )),
        WireFaultCode::NotFound
    );
}

#[tokio::test]
async fn browser_channel_is_refused_even_for_self() {
    let env = open_env();
    let alice_id = env.user_dir.user_id("alice").expect("alice resolves");
    let session = Session::new(
        alice_id,
        "alice".to_string(),
        SessionPermissions::new(false, false, vec![]),
        TransportKind::WebSocket,
        BindingMode::TlsNoExport,
        [0; 32],
        env.now,
    );
    assert_eq!(
        fault_code_of(list_auth_keys(ctx(&env, &session), None)),
        WireFaultCode::PermissionDenied
    );
    assert_eq!(
        fault_code_of(begin_enrollment(
            ctx(&env, &session),
            None,
            AuthKeyAlgorithm::Ed25519,
            vec![0x77; 32],
            "laptop".to_string()
        )),
        WireFaultCode::PermissionDenied
    );
    assert_eq!(
        fault_code_of(
            add_auth_key(
                ctx(&env, &session),
                None,
                None,
                "c".to_string(),
                vec![0x77; 32],
                vec![0u8; 64]
            )
            .await
        ),
        WireFaultCode::PermissionDenied
    );
    assert_eq!(
        fault_code_of(revoke_auth_key(ctx(&env, &session), None, None, "k-1".to_string()).await),
        WireFaultCode::PermissionDenied
    );
}

#[test]
fn stale_session_is_refused_fresh_is_allowed() {
    let env = open_env();
    let alice_id = env.user_dir.user_id("alice").expect("alice resolves");
    let mut stale = fresh_session(&env, alice_id, "alice", false);
    stale.created_at_ns = env.now.saturating_sub(10 * ns::MINUTE);
    assert_eq!(
        fault_code_of(list_auth_keys(ctx(&env, &stale), None)),
        WireFaultCode::PermissionDenied
    );
    let fresh = fresh_session(&env, alice_id, "alice", false);
    let DbResponse::AuthKeysListed { .. } = list_auth_keys(ctx(&env, &fresh), None) else {
        panic!("expected AuthKeysListed");
    };
}

#[tokio::test]
async fn begin_and_add_happy_path() {
    let env = open_env();
    let alice_id = env.user_dir.user_id("alice").expect("alice resolves");
    let session = fresh_session(&env, alice_id, "alice", false);
    let keypair = Ed25519Keypair::from_seed(&[0x77; 32]);
    let public_key = keypair.public_bytes().to_vec();

    let (challenge_id, message) = begin_for(&env, &session, &keypair);
    let signature = keypair.sign(&message).to_vec();
    let response = add_auth_key(
        ctx(&env, &session),
        None,
        None,
        challenge_id,
        public_key.clone(),
        signature,
    )
    .await;
    let DbResponse::AuthKeyAdded { user, key } = response else {
        panic!("expected AuthKeyAdded");
    };
    assert_eq!(user.as_deref(), Some("alice"));
    assert_eq!(
        key.fingerprint,
        auth_key_fingerprint(AuthKeyAlgorithm::Ed25519, &public_key).expect("fingerprint")
    );
    assert_eq!(key.revoked_at_ns, None);
    let keys = env
        .user_dir
        .list_auth_keys_by_user_id(&alice_id)
        .expect("list keys");
    assert_eq!(keys.iter().filter(|k| k.is_active()).count(), 1);
}

#[tokio::test]
async fn add_with_signature_by_a_different_key_is_refused() {
    let env = open_env();
    let alice_id = env.user_dir.user_id("alice").expect("alice resolves");
    let session = fresh_session(&env, alice_id, "alice", false);
    let keypair = Ed25519Keypair::from_seed(&[0x77; 32]);
    let other = Ed25519Keypair::from_seed(&[0x78; 32]);
    let public_key = keypair.public_bytes().to_vec();
    let (challenge_id, message) = begin_for(&env, &session, &keypair);
    let signature = other.sign(&message).to_vec();
    let response = add_auth_key(
        ctx(&env, &session),
        None,
        None,
        challenge_id,
        public_key,
        signature,
    )
    .await;
    assert_eq!(fault_code_of(response), WireFaultCode::AccessDenied);
    let keys = env
        .user_dir
        .list_auth_keys_by_user_id(&alice_id)
        .expect("list keys");
    assert!(keys.iter().filter(|k| k.is_active()).count() == 0);
}

#[tokio::test]
async fn add_with_mismatched_public_key_conflicts() {
    let env = open_env();
    let alice_id = env.user_dir.user_id("alice").expect("alice resolves");
    let session = fresh_session(&env, alice_id, "alice", false);
    let keypair = Ed25519Keypair::from_seed(&[0x77; 32]);
    let (challenge_id, message) = begin_for(&env, &session, &keypair);
    let other = Ed25519Keypair::from_seed(&[0x78; 32]);
    let signature = keypair.sign(&message).to_vec();
    let response = add_auth_key(
        ctx(&env, &session),
        None,
        None,
        challenge_id,
        other.public_bytes().to_vec(),
        signature,
    )
    .await;
    assert_eq!(fault_code_of(response), WireFaultCode::ConflictingBinding);
}

#[tokio::test]
async fn reused_challenge_id_is_refused_and_enrolls_no_second_key() {
    let env = open_env();
    let alice_id = env.user_dir.user_id("alice").expect("alice resolves");
    let session = fresh_session(&env, alice_id, "alice", false);
    let keypair = Ed25519Keypair::from_seed(&[0x77; 32]);
    let public_key = keypair.public_bytes().to_vec();
    let (challenge_id, message) = begin_for(&env, &session, &keypair);
    let signature = keypair.sign(&message).to_vec();
    let first = add_auth_key(
        ctx(&env, &session),
        None,
        None,
        challenge_id.clone(),
        public_key.clone(),
        signature.clone(),
    )
    .await;
    assert!(matches!(first, DbResponse::AuthKeyAdded { .. }));
    let second = add_auth_key(
        ctx(&env, &session),
        None,
        None,
        challenge_id,
        public_key,
        signature,
    )
    .await;
    assert_eq!(fault_code_of(second), WireFaultCode::Validation);
    let keys = env
        .user_dir
        .list_auth_keys_by_user_id(&alice_id)
        .expect("list keys");
    assert_eq!(keys.iter().filter(|k| k.is_active()).count(), 1);
}

#[tokio::test]
async fn challenge_bound_to_the_approving_session() {
    let env = open_env();
    let alice_id = env.user_dir.user_id("alice").expect("alice resolves");
    let session = fresh_session(&env, alice_id, "alice", false);
    let keypair = Ed25519Keypair::from_seed(&[0x77; 32]);
    let (challenge_id, message) = begin_for(&env, &session, &keypair);
    let signature = keypair.sign(&message).to_vec();
    let mut other_session = fresh_session(&env, alice_id, "alice", false);
    other_session.session_id = [0x99; 32];
    let response = add_auth_key(
        ctx(&env, &other_session),
        None,
        None,
        challenge_id,
        keypair.public_bytes().to_vec(),
        signature,
    )
    .await;
    assert_eq!(fault_code_of(response), WireFaultCode::ConflictingBinding);
}

#[tokio::test]
async fn challenge_from_another_store_instance_is_refused() {
    // Cross-instance replay is caught at consumption (the foreign store
    // does not know the id); the instance-binding check itself is covered
    // in `auth_key_challenges_tests::stores_have_distinct_instance_bindings`.
    let env = open_env();
    let alice_id = env.user_dir.user_id("alice").expect("alice resolves");
    let session = fresh_session(&env, alice_id, "alice", false);
    let keypair = Ed25519Keypair::from_seed(&[0x77; 32]);
    let (challenge_id, message) = begin_for(&env, &session, &keypair);
    let signature = keypair.sign(&message).to_vec();
    let other_store = AuthKeyEnrollmentChallenges::new();
    let foreign = KeyAdminContext {
        admin: Some(&env.admin),
        session: &session,
        challenges: &other_store,
    };
    let response = add_auth_key(
        foreign,
        None,
        None,
        challenge_id,
        keypair.public_bytes().to_vec(),
        signature,
    )
    .await;
    assert_eq!(fault_code_of(response), WireFaultCode::Validation);
}

#[tokio::test]
async fn credential_epoch_change_between_begin_and_add_conflicts() {
    let env = open_env();
    let alice_id = env.user_dir.user_id("alice").expect("alice resolves");
    let session = fresh_session(&env, alice_id, "alice", false);
    let keypair = Ed25519Keypair::from_seed(&[0x77; 32]);
    let (challenge_id, message) = begin_for(&env, &session, &keypair);
    env.user_dir
        .set_superuser("alice", true, env.now)
        .expect("bump epoch");
    let signature = keypair.sign(&message).to_vec();
    let response = add_auth_key(
        ctx(&env, &session),
        None,
        None,
        challenge_id,
        keypair.public_bytes().to_vec(),
        signature,
    )
    .await;
    assert_eq!(fault_code_of(response), WireFaultCode::ConflictingBinding);
    let keys = env
        .user_dir
        .list_auth_keys_by_user_id(&alice_id)
        .expect("list keys");
    assert!(keys.iter().filter(|k| k.is_active()).count() == 0);
}

#[tokio::test]
async fn revoke_roundtrip_and_unknown_kid() {
    let env = open_env();
    let alice_id = env.user_dir.user_id("alice").expect("alice resolves");
    let session = fresh_session(&env, alice_id, "alice", false);
    let keypair = Ed25519Keypair::from_seed(&[0x77; 32]);
    let public_key = keypair.public_bytes().to_vec();
    let (challenge_id, message) = begin_for(&env, &session, &keypair);
    let signature = keypair.sign(&message).to_vec();
    let DbResponse::AuthKeyAdded { key, .. } = add_auth_key(
        ctx(&env, &session),
        None,
        None,
        challenge_id,
        public_key,
        signature,
    )
    .await
    else {
        panic!("expected AuthKeyAdded");
    };
    let response = revoke_auth_key(ctx(&env, &session), None, None, key.kid.clone()).await;
    let DbResponse::AuthKeyRevoked { user, kid } = response else {
        panic!("expected AuthKeyRevoked");
    };
    assert_eq!(user.as_deref(), Some("alice"));
    assert_eq!(kid, key.kid);
    let keys = env
        .user_dir
        .list_auth_keys_by_user_id(&alice_id)
        .expect("list keys");
    assert!(keys.iter().any(|k| k.kid == kid && !k.is_active()));
    assert_eq!(
        fault_code_of(
            revoke_auth_key(ctx(&env, &session), None, None, "k-missing".to_string()).await
        ),
        WireFaultCode::NotFound
    );
}

#[tokio::test]
async fn last_recovery_credential_revocation_is_refused() {
    let env = open_env();
    let alice_id = env.user_dir.user_id("alice").expect("alice resolves");
    let session = fresh_session(&env, alice_id, "alice", false);
    let keypair = Ed25519Keypair::from_seed(&[0x77; 32]);
    let public_key = keypair.public_bytes().to_vec();
    let (challenge_id, message) = begin_for(&env, &session, &keypair);
    let signature = keypair.sign(&message).to_vec();
    let DbResponse::AuthKeyAdded { key, .. } = add_auth_key(
        ctx(&env, &session),
        None,
        None,
        challenge_id,
        public_key,
        signature,
    )
    .await
    else {
        panic!("expected AuthKeyAdded");
    };
    env.user_dir
        .set_password_login_disabled("alice", true, "test", env.now)
        .expect("disable password login");
    let response = revoke_auth_key(ctx(&env, &session), None, None, key.kid.clone()).await;
    assert_eq!(fault_code_of(response), WireFaultCode::Validation);
    let keys = env
        .user_dir
        .list_auth_keys_by_user_id(&alice_id)
        .expect("list keys");
    assert!(keys.iter().any(|k| k.kid == key.kid && k.is_active()));
}

#[tokio::test]
async fn revoke_ends_only_the_sessions_of_that_key() {
    let env = open_env();
    let alice_id = env.user_dir.user_id("alice").expect("alice resolves");
    let bob_id = insert_bob(&env);
    let session = fresh_session(&env, alice_id, "alice", false);
    let lost = enroll(&env, &session, 0x77).await;
    let kept = enroll(&env, &session, 0x78).await;

    let cut = watched_cut(&env);
    let by_lost = live_session(&env, &cut, alice_id, &lost);
    let by_kept = live_session(&env, &cut, alice_id, &kept);
    let by_password = live_session(&env, &cut, alice_id, "");
    let bob = live_session(&env, &cut, bob_id, "");

    let DbResponse::AuthKeyRevoked { .. } =
        revoke_auth_key(ctx(&env, &session), None, None, lost).await
    else {
        panic!("expected AuthKeyRevoked");
    };

    assert!(!is_live(&cut, &by_lost));
    assert!(is_live(&cut, &by_kept), "another key keeps working");
    assert!(is_live(&cut, &by_password), "the password keeps working");
    assert!(is_live(&cut, &bob), "another user is unaffected");
}

#[tokio::test]
async fn an_account_change_ends_every_session_of_that_user() {
    let env = open_env();
    let alice_id = env.user_dir.user_id("alice").expect("alice resolves");
    let bob_id = insert_bob(&env);
    let cut = watched_cut(&env);
    let first = live_session(&env, &cut, alice_id, "");
    let second = live_session(&env, &cut, alice_id, "");
    let bob = live_session(&env, &cut, bob_id, "");

    env.user_dir
        .set_superuser("alice", false, env.now + 1)
        .expect("no-op");
    assert!(is_live(&cut, &first), "nothing changed, nothing ends");

    env.user_dir
        .set_replicator("alice", true, env.now + 1)
        .expect("grant");
    assert!(!is_live(&cut, &first));
    assert!(!is_live(&cut, &second));
    assert!(is_live(&cut, &bob), "another user is unaffected");

    env.user_dir.remove("bob").expect("drop bob");
    assert!(!is_live(&cut, &bob));
}

#[tokio::test]
async fn a_quarantine_ends_every_session() {
    let env = open_env();
    let alice_id = env.user_dir.user_id("alice").expect("alice resolves");
    let cut = watched_cut(&env);
    let alice = live_session(&env, &cut, alice_id, "");

    env.user_dir
        .quarantine_all_credentials("test", env.now + 1)
        .expect("quarantine");

    assert!(!is_live(&cut, &alice));
}

#[tokio::test]
async fn signature_outside_the_enrollment_transcript_is_refused() {
    let env = open_env();
    let alice_id = env.user_dir.user_id("alice").expect("alice resolves");
    let session = fresh_session(&env, alice_id, "alice", false);
    let keypair = Ed25519Keypair::from_seed(&[0x77; 32]);
    let own_key = env.identity.current_pub();
    // The bare nonce, another server's identity, another account.
    let forgeries: [Forgery; 3] = [
        |_, _, begun| begun.nonce.to_vec(),
        |_, keypair, begun| transcript(&[5; 32], "alice", keypair, begun),
        |server_key, keypair, begun| transcript(server_key, "bob", keypair, begun),
    ];
    for forge in forgeries {
        let begun = begin_challenge(&env, &session, &keypair);
        let signature = keypair.sign(&forge(&own_key, &keypair, &begun)).to_vec();
        let response = add_auth_key(
            ctx(&env, &session),
            None,
            None,
            begun.challenge_id,
            keypair.public_bytes().to_vec(),
            signature,
        )
        .await;
        assert_eq!(fault_code_of(response), WireFaultCode::AccessDenied);
    }
    assert!(env
        .user_dir
        .list_auth_keys_by_user_id(&alice_id)
        .expect("list keys")
        .is_empty());
}

#[tokio::test]
async fn previous_server_key_is_accepted_during_rotation_overlap() {
    let env = open_env();
    let alice_id = env.user_dir.user_id("alice").expect("alice resolves");
    let session = fresh_session(&env, alice_id, "alice", false);
    let keypair = Ed25519Keypair::from_seed(&[0x77; 32]);
    let session_key = env.identity.current_pub();
    env.identity.rotate(env.now).expect("rotate");
    let begun = begin_challenge(&env, &session, &keypair);
    let signature = keypair
        .sign(&transcript(&session_key, "alice", &keypair, &begun))
        .to_vec();
    let response = add_auth_key(
        ctx(&env, &session),
        None,
        None,
        begun.challenge_id,
        keypair.public_bytes().to_vec(),
        signature,
    )
    .await;
    assert!(matches!(response, DbResponse::AuthKeyAdded { .. }));
}

#[tokio::test]
async fn audit_actor_names_the_user_and_the_session() {
    let env = open_env();
    let alice_id = env.user_dir.user_id("alice").expect("alice resolves");
    let session = fresh_session(&env, alice_id, "alice", false);
    let keypair = Ed25519Keypair::from_seed(&[0x77; 32]);
    let (challenge_id, message) = begin_for(&env, &session, &keypair);
    let signature = keypair.sign(&message).to_vec();
    let response = add_auth_key(
        ctx(&env, &session),
        None,
        None,
        challenge_id,
        keypair.public_bytes().to_vec(),
        signature,
    )
    .await;
    assert!(matches!(response, DbResponse::AuthKeyAdded { .. }));
    let audit = env.user_dir.list_auth_key_audit_records().expect("audit");
    assert_eq!(
        audit[0].actor,
        format!(
            "alice user-{} session-{}",
            hex::encode(alice_id),
            "aa".repeat(8)
        )
    );
}

#[tokio::test]
async fn revoke_that_may_be_committed_still_ends_sessions() {
    let env = open_env();
    let alice_id = env.user_dir.user_id("alice").expect("alice resolves");
    let session = fresh_session(&env, alice_id, "alice", false);
    let kid = enroll(&env, &session, 0x77).await;
    let cut = watched_cut(&env);
    let by_key = live_session(&env, &cut, alice_id, &kid);

    env.user_dir.inject_persist_fault(true);
    let response = revoke_auth_key(ctx(&env, &session), None, None, kid).await;

    assert_eq!(fault_code_of(response), WireFaultCode::Internal);
    assert!(!is_live(&cut, &by_key));
}

/// With the only blocking thread parked, both writers must stay pending: a
/// commit run on the async worker would complete on the first poll.
#[test]
fn key_commits_wait_for_a_blocking_thread() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(1)
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let env = open_env();
        let alice_id = env.user_dir.user_id("alice").expect("alice resolves");
        let session = fresh_session(&env, alice_id, "alice", false);
        let keypair = Ed25519Keypair::from_seed(&[0x77; 32]);
        let (challenge_id, message) = begin_for(&env, &session, &keypair);
        let signature = keypair.sign(&message).to_vec();

        let (release, parked) = std::sync::mpsc::channel::<()>();
        let blocker = tokio::task::spawn_blocking(move || parked.recv());
        let mut add = Box::pin(add_auth_key(
            ctx(&env, &session),
            None,
            None,
            challenge_id,
            keypair.public_bytes().to_vec(),
            signature,
        ));
        assert!(futures_util::poll!(add.as_mut()).is_pending());
        release.send(()).expect("release");
        let DbResponse::AuthKeyAdded { key, .. } = add.await else {
            panic!("expected AuthKeyAdded");
        };
        blocker.await.expect("blocker").expect("released");

        let (release, parked) = std::sync::mpsc::channel::<()>();
        let blocker = tokio::task::spawn_blocking(move || parked.recv());
        let mut revoke = Box::pin(revoke_auth_key(ctx(&env, &session), None, None, key.kid));
        assert!(futures_util::poll!(revoke.as_mut()).is_pending());
        release.send(()).expect("release");
        assert!(matches!(revoke.await, DbResponse::AuthKeyRevoked { .. }));
        blocker.await.expect("blocker").expect("released");
    });
}

/// A dropped request leaves its commit running, so it stays counted for
/// shutdown until the blocking job ends.
#[test]
fn a_dropped_key_commit_is_counted_until_its_thread_ends() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(1)
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let env = open_env();
        let alice_id = env.user_dir.user_id("alice").expect("alice resolves");
        let session = fresh_session(&env, alice_id, "alice", false);
        let keypair = Ed25519Keypair::from_seed(&[0x77; 32]);
        let (challenge_id, message) = begin_for(&env, &session, &keypair);
        let signature = keypair.sign(&message).to_vec();
        let jobs = Arc::clone(env.user_dir.background_jobs());

        let (release, parked) = std::sync::mpsc::channel::<()>();
        let blocker = tokio::task::spawn_blocking(move || parked.recv());
        let mut add = Box::pin(add_auth_key(
            ctx(&env, &session),
            None,
            None,
            challenge_id,
            keypair.public_bytes().to_vec(),
            signature,
        ));
        assert!(futures_util::poll!(add.as_mut()).is_pending());
        drop(add);
        assert_eq!(jobs.live(), 1);

        release.send(()).expect("release");
        jobs.settle(tokio::time::Instant::now() + Duration::from_secs(120))
            .await
            .expect("the commit ends");
        blocker.await.expect("blocker").expect("released");
    });
}
