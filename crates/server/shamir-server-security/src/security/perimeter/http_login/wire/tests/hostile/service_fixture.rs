//! Minimal service fixture for hostile-refusal state assertions.
//!
//! Mirrors the construction in the service test fixture (which is private to
//! that module) using only public APIs, so the wire hostile suite can drive
//! the real BEGIN/FINISH service entry points.

use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use std::time::Instant;

use shamir_connect::common::crypto::{hmac_sha256, sha256, StoredKey};
use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::server::admin::UserDirectory;
use shamir_connect::server::audit_chain::{
    AuditAppender, AuditChain, AuditChainWriter, AuditEntry,
};
use shamir_connect::server::config::ServerSecrets;
use shamir_connect::server::http_login::{build_transcript, HttpLoginTranscriptInput};
use shamir_connect::server::lockout::InMemoryLockoutStore;
use shamir_connect::server::token::OwnerFloors;
use shamir_connect::server::user_record::UserRecord;
use shamir_connect::server::TokenSessionStore;
use tempfile::TempDir;
use zeroize::Zeroizing;

use crate::config::TokensConfig;
use crate::http_login::admission::{AdmissionState, LoginClock, Source};
use crate::http_login::pending::{PendingEntry, PendingId, PendingStore};
use crate::http_login::service::{LoginServiceContext, LoginServiceOptions};
use crate::security::tokens::{TokenService, TokenServiceOptions};
use crate::security::user_directory::FjallUserDirectory;

/// Must match the username encoded in the accepted BEGIN seed (`alice`), so
/// the accepted begin control actually authenticates against this account.
pub(super) const SERVICE_USER: &str = "alice";
pub(super) const CLIENT_KEY: [u8; 32] = [7; 32];

struct Owners;
impl OwnerFloors for Owners {
    fn floor_if_present(&self, _: &[u8; 16]) -> Option<u64> {
        Some(0)
    }
}

struct NoopAppender;
impl AuditAppender for NoopAppender {
    fn append_entry(&self, _: &AuditEntry) -> Result<(), std::io::Error> {
        Ok(())
    }

    fn checkpoint(&self, _: u64, _: &[u8; 32]) -> Result<(), std::io::Error> {
        Ok(())
    }
}

pub(super) struct FixedClock;
impl LoginClock for FixedClock {
    fn now(&self) -> Instant {
        Instant::now()
    }
}

pub(super) struct ServiceFixture {
    pub(super) _temp: TempDir,
    pub(super) context: LoginServiceContext,
}

pub(super) fn source() -> Source {
    Source::from_ip(IpAddr::V4(Ipv4Addr::LOCALHOST))
}

fn kdf_params() -> KdfParams {
    KdfParams {
        memory_kb: 19_456,
        time: 2,
        parallelism: 1,
        argon2_version: 0x13,
    }
}

/// Build the service context with one eligible login user.
pub(super) async fn service_fixture() -> ServiceFixture {
    let temp = TempDir::new().expect("temporary fixture directory");
    let users =
        Arc::new(FjallUserDirectory::open(temp.path().join("users")).expect("user directory"));
    users
        .insert(
            SERVICE_USER.to_owned(),
            UserRecord {
                salt: [4; 16],
                stored_key: StoredKey(sha256(&CLIENT_KEY)),
                server_key: Zeroizing::new([8; 32]),
                kdf_params: kdf_params(),
                tickets_invalid_before_ns: 0,
            },
        )
        .expect("seed login user");
    let audit = Arc::new(AuditChainWriter::new(
        AuditChain::new([8; 32]),
        Arc::new(NoopAppender),
    ));
    let tokens = Arc::new(
        TokenService::open_with_clock(TokenServiceOptions {
            data_dir: temp.path().join("tokens"),
            token_key: Zeroizing::new([5; 32]),
            owners: Arc::new(Owners),
            sessions: Arc::new(TokenSessionStore::new()),
            audit,
            config: TokensConfig::default(),
            read_only_node: false,
            clock: Arc::new(|| Some(90_000_000_000)),
        })
        .await
        .expect("token service"),
    );
    let lockout = Arc::new(InMemoryLockoutStore::new());
    let test_clock = Arc::new(FixedClock);
    let context = LoginServiceContext::new(LoginServiceOptions {
        users,
        tokens,
        lockout: Arc::clone(&lockout),
        secrets: Arc::new(ServerSecrets {
            server_secret: [7; 32],
            lockout_secret: [9; 32],
        }),
        default_kdf: kdf_params(),
        hardening: false,
        security_class: 0,
        listener_id: [3; 16],
        pending: Arc::new(PendingStore::new(test_clock)),
        admission: Arc::new(AdmissionState::new(Arc::new(FixedClock))),
        token_config: TokensConfig::default(),
        read_only: false,
        unix_clock: Arc::new(|| Some(90_000_000_000)),
        audit: None,
    })
    .expect("login context");
    ServiceFixture {
        _temp: temp,
        context,
    }
}

/// Insert a live pending entry for `id` and return the transcript the client
/// must prove against.
pub(super) async fn insert_pending(
    fixture: &ServiceFixture,
    id: [u8; 32],
    scope_bytes: &[u8],
) -> Vec<u8> {
    let users = Arc::clone(&fixture.context.users);
    let user_id = users.user_id(SERVICE_USER).expect("seeded user has an id");
    let transcript = build_transcript(&HttpLoginTranscriptInput {
        protocol_version: 1,
        binding_mode: 3,
        security: fixture.context.security_class,
        listener_id: &fixture.context.listener_id,
        handshake_id: &id,
        user: SERVICE_USER,
        client_nonce: &[1; 32],
        server_nonce: &[2; 32],
        salt: &[4; 16],
        memory_kb: 19_456,
        time: 2,
        parallelism: 1,
        argon2_version: 0x13,
        scope_bytes,
    })
    .expect("build retained transcript");
    fixture
        .context
        .pending
        .insert(
            PendingId(id),
            PendingEntry {
                transcript: Zeroizing::new(transcript.clone()),
                user_id: Some(user_id),
                stored_key: Zeroizing::new(sha256(&CLIENT_KEY)),
                server_key: Zeroizing::new([8; 32]),
                tickets_invalid_before_ns: 0,
                begin_time_ns: 1,
                eligible: true,
                listener_id: fixture.context.listener_id,
                security_class: fixture.context.security_class,
                source: source(),
            },
        )
        .await
        .expect("insert pending entry");
    transcript
}

/// The valid client proof for a transcript.
pub(super) fn client_proof(transcript: &[u8]) -> [u8; 32] {
    let signature = hmac_sha256(&sha256(&CLIENT_KEY), transcript);
    core::array::from_fn(|index| CLIENT_KEY[index] ^ signature[index])
}
