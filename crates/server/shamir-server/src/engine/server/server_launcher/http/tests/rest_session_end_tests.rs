//! A logout takes the family's REST session and its outstanding nonces.

use std::sync::Arc;

use shamir_connect::common::credential::HolderSigner;
use shamir_connect::common::handle::SessionIdentity;
use shamir_connect::common::time::UnixNanos;
use shamir_connect::common::transcript::SessionBindingProfile;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::dispatch::RequestHandler;
use shamir_connect::server::family::snapshot::NewFamily;
use shamir_connect::server::family::store::SessionFamilyStore;
use shamir_connect::server::rest_nonce::store::RestNonceStore;
use shamir_connect::server::session::{Session, SessionPermissions, SessionStore};
use shamir_db::ShamirDb;
use shamir_query_builder::wire::admin::{issue_rest_nonces, logout, open_rest_session};
use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::wire::DbResponse;
use zeroize::Zeroizing;

use super::super::RestControl;
use crate::db_handler::ShamirDbHandler;

const AUTHORITY: &str = "api.example:8443";
const AUDIENCE: &str = "rest:api.example:8443";

#[tokio::test]
async fn logout_drops_the_rest_session_and_its_nonces() {
    let families = Arc::new(SessionFamilyStore::new());
    let sessions = Arc::new(SessionStore::new());
    let nonces = Arc::new(RestNonceStore::new());
    let db = Arc::new(ShamirDb::init_memory().await.expect("init shamir"));
    let handler = ShamirDbHandler::new(db)
        .with_session_store(Arc::clone(&sessions))
        .with_session_family_store(Arc::clone(&families));
    handler.bind_rest_control(RestControl::new(
        Arc::clone(&families),
        Arc::clone(&nonces),
        AUTHORITY.to_owned(),
        AUDIENCE.to_owned(),
        [0; 32],
        shamir_sync::version::query_version_range().0,
        shamir_sync::version::query_version_range().1,
    ));

    let now = UnixNanos::now().as_u64();
    let holder = HolderSigner::Mac(Zeroizing::new([0x41; 32]));
    let opened = families
        .open_family(
            NewFamily {
                user_id: [0x02; 16],
                credential_id: String::new(),
                credential_epoch: 0,
                audience: "shamir-db".to_owned(),
                origin: None,
                binding: SessionBindingProfile::new(
                    "tcp".to_owned(),
                    TransportKind::Tcp,
                    BindingMode::TlsExporter,
                    [0x5a; 32],
                ),
                holder: holder.verifying(),
            },
            now,
        )
        .expect("open family");
    let identity: SessionIdentity = opened.internal_identity;
    let row = sessions.insert(
        *identity.as_bytes(),
        Session::new(
            [0x02; 16],
            "alice".to_owned(),
            SessionPermissions::new(false, false, Vec::new()),
            TransportKind::Tcp,
            BindingMode::TlsExporter,
            [0; 32],
            now,
        ),
    );

    let reply = handler.rest_reply(&row, &open_rest_session(AUTHORITY));
    let DbResponse::RestSessionOpened {
        query_version_min,
        query_version_max,
        ..
    } = reply
    else {
        panic!("expected RestSessionOpened, got {reply:?}");
    };
    // The reply carries the range passed through `RestControl`; the
    // server ALWAYS sends both members.
    let (expected_min, expected_max) = shamir_sync::version::query_version_range();
    assert_eq!(
        (query_version_min, query_version_max),
        (Some(expected_min), Some(expected_max))
    );
    let reply = handler.rest_reply(&row, &issue_rest_nonces(3));
    assert!(
        matches!(reply, DbResponse::RestNoncesIssued { .. }),
        "{reply:?}"
    );
    assert_eq!(nonces.outstanding_for_family(&identity), 3);

    let body = wire_encode(&logout(false)).expect("encode logout");
    let conn = ConnectionServices::without_push(0);
    handler
        .handle(&row, &body, &conn)
        .await
        .expect("logout reply");

    assert_eq!(nonces.outstanding_for_family(&identity), 0);
    assert!(families
        .rest_snapshot(&identity, UnixNanos::now().as_u64())
        .is_none());
}
