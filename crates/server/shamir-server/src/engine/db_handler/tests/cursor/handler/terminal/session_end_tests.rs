//! `Logout` and `KickSessions` in the handler: what a session takes with it,
//! a request racing with the end, and the kick gates.

use std::sync::Arc;

use shamir_connect::common::credential::HolderSigner;
use shamir_connect::common::handle::SessionIdentity;
use shamir_connect::common::time::UnixNanos;
use shamir_connect::common::transcript::SessionBindingProfile;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::family::snapshot::{NewFamily, OpenedFamily};
use shamir_connect::server::family::store::SessionFamilyStore;
use shamir_connect::server::session::{Session, SessionPermissions, SessionStore};
use shamir_query_builder::query::Query;
use shamir_query_types::hmac::{canonical_db_request, compute_tag_hex};
use shamir_query_types::wire::{DbRequest, DbResponse, SessionsEnded, WireFaultCode};
use zeroize::Zeroizing;

use super::super::common::{
    alice_session, build_handler_with_rows, create_cursor_req, other_session, send,
};
use crate::db_handler::config::CursorLimitsCap;
use crate::db_handler::handler::ShamirDbHandler;
use crate::version::CURRENT_QUERY_LANG_VERSION;

struct Env {
    handler: ShamirDbHandler,
    sessions: Arc<SessionStore>,
    families: Arc<SessionFamilyStore>,
}

async fn env() -> Env {
    let sessions = Arc::new(SessionStore::new());
    let families = Arc::new(SessionFamilyStore::new());
    let handler = build_handler_with_rows(2, CursorLimitsCap::UNLIMITED)
        .await
        .with_session_store(Arc::clone(&sessions))
        .with_session_family_store(Arc::clone(&families));
    Env {
        handler,
        sessions,
        families,
    }
}

impl Env {
    /// A family with its session row, as a login leaves them.
    fn login(&self, session: Session) -> (OpenedFamily, Arc<Session>) {
        let holder = HolderSigner::Mac(Zeroizing::new([0x41; 32]));
        let opened = self
            .families
            .open_family(
                NewFamily {
                    user_id: session.user_id,
                    credential_id: String::new(),
                    credential_epoch: 0,
                    audience: "shamir-db".to_owned(),
                    origin: None,
                    binding: SessionBindingProfile::new(
                        "native-tcp".to_owned(),
                        TransportKind::Tcp,
                        BindingMode::TlsExporter,
                        [0x5a; 32],
                    ),
                    holder: holder.verifying(),
                },
                UnixNanos::now().as_u64(),
            )
            .expect("open family");
        let row = self
            .sessions
            .insert(*opened.internal_identity.as_bytes(), session);
        (opened, row)
    }

    fn live(&self, identity: &SessionIdentity) -> bool {
        self.families
            .family_ids_of_user(&[0xAB; 16])
            .contains(identity)
    }

    async fn open_cursor_and_transaction(&self, session: &Session) {
        let query = Query::with_repo("main", "items")
            .build()
            .expect("query builder");
        let request = create_cursor_req(&self.handler, query, 1).await;
        let page = send(&self.handler, session, request).await;
        assert!(matches!(page, DbResponse::CursorPage { .. }), "{page:?}");
        let opened = send(&self.handler, session, tx_begin()).await;
        assert!(matches!(opened, DbResponse::TxOpened { .. }), "{opened:?}");
    }
}

fn tx_begin() -> DbRequest {
    DbRequest::TxBegin {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "app".to_string(),
        repo: "main".to_string(),
        isolation: None,
    }
}

fn ended_count(response: DbResponse) -> u32 {
    match response {
        DbResponse::SessionsEnded(SessionsEnded { count, .. }) => count,
        other => panic!("expected SessionsEnded, got {other:?}"),
    }
}

fn fault_of(response: DbResponse) -> WireFaultCode {
    match response {
        DbResponse::Error { fault } => fault.code,
        other => panic!("expected an error, got {other:?}"),
    }
}

#[tokio::test]
async fn logout_takes_the_family_row_cursor_and_transaction() {
    let env = env().await;
    let (opened, session) = env.login(alice_session());
    let (kept, _other) = env.login(alice_session());
    env.open_cursor_and_transaction(&session).await;
    assert_eq!(env.handler.cursor_registry().len(), 1);

    let response = send(
        &env.handler,
        &session,
        DbRequest::Logout {
            other_sessions: false,
        },
    )
    .await;

    assert_eq!(ended_count(response), 1);
    assert!(session.is_ended());
    assert!(!env.live(&opened.internal_identity));
    assert!(env
        .sessions
        .peek(opened.internal_identity.as_bytes())
        .is_none());
    assert_eq!(env.handler.cursor_registry().len(), 0);
    assert!(env
        .handler
        .tx_registry()
        .remove_for_session(&session.session_id)
        .is_none());
    assert!(env.live(&kept.internal_identity), "only the own session");
}

#[tokio::test]
async fn logout_with_other_sessions_ends_the_users_sessions_only() {
    let env = env().await;
    let (_first, session) = env.login(alice_session());
    let (second, row) = env.login(alice_session());
    let (_bob, bob) = env.login(other_session());
    env.open_cursor_and_transaction(&row).await;

    let response = send(
        &env.handler,
        &session,
        DbRequest::Logout {
            other_sessions: true,
        },
    )
    .await;

    assert_eq!(ended_count(response), 2);
    assert!(!env.live(&second.internal_identity));
    assert!(row.is_ended());
    assert_eq!(env.handler.cursor_registry().len(), 0);
    assert!(!bob.is_ended());
    assert_eq!(env.families.family_ids_of_user(&bob.user_id).len(), 1);
}

#[tokio::test]
async fn a_request_racing_with_the_end_registers_nothing() {
    let env = env().await;
    let (_opened, session) = env.login(alice_session());
    session.mark_ended();

    let begun = send(&env.handler, &session, tx_begin()).await;
    assert_eq!(fault_of(begun), WireFaultCode::AccessDenied);
    assert!(env
        .handler
        .tx_registry()
        .remove_for_session(&session.session_id)
        .is_none());

    let query = Query::with_repo("main", "items")
        .build()
        .expect("query builder");
    let request = create_cursor_req(&env.handler, query, 1).await;
    let page = send(&env.handler, &session, request).await;
    assert_eq!(fault_of(page), WireFaultCode::AccessDenied);
    assert_eq!(env.handler.cursor_registry().len(), 0);
}

fn kick(hmac: Option<String>) -> DbRequest {
    DbRequest::KickSessions {
        user: "bob".to_string(),
        session: None,
        hmac,
    }
}

#[tokio::test]
async fn kick_checks_superuser_then_hmac() {
    let env = env().await;
    let (_alice, plain) = env.login(alice_session());
    let mut admin = alice_session();
    admin.permissions = SessionPermissions::new(true, false, Vec::new());
    let (_admin, admin) = env.login(admin);
    let tag_of = |session: &Session| {
        let canonical = canonical_db_request(&kick(None)).expect("canonical");
        compute_tag_hex(&session.hmac_key(), &canonical)
    };

    let refused = send(&env.handler, &plain, kick(Some(tag_of(&plain)))).await;
    assert_eq!(fault_of(refused), WireFaultCode::PermissionDenied);
    let untagged = send(&env.handler, &admin, kick(None)).await;
    assert_eq!(fault_of(untagged), WireFaultCode::HmacRequired);
    let foreign = send(&env.handler, &admin, kick(Some(tag_of(&plain)))).await;
    assert_eq!(fault_of(foreign), WireFaultCode::HmacMismatch);
    // Past both gates: this handler has no user directory to resolve `bob`.
    let tagged = send(&env.handler, &admin, kick(Some(tag_of(&admin)))).await;
    assert_eq!(fault_of(tagged), WireFaultCode::UnsupportedOperation);
}
