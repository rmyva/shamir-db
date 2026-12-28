//! Tests for the REST dispatcher's operation-surface gating and dispatch.

use std::sync::Arc;

use shamir_collections::TMap;
use shamir_connect::common::credential::HolderSigner;
use shamir_connect::common::crypto::Ed25519Keypair;
use shamir_connect::common::transcript::SessionBindingProfile;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::dispatch::{HandlerFuture, RequestHandler};
use shamir_connect::server::family::snapshot::NewFamily;
use shamir_connect::server::family::store::SessionFamilyStore;
use shamir_connect::server::session::{Session, SessionPermissions};
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl::auth::{create_user, grant_role};
use shamir_query_types::batch::{BatchLimits, BatchOp, BatchRequest, QueryEntry};
use shamir_query_types::read::OpSlot;
use shamir_query_types::subscribe::{DeliverMode, SubscribeOp, SubscriptionSource};
use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::wire::{DbRequest, CURRENT_QUERY_LANG_VERSION};
use shamir_query_types::TableRef;
use shamir_transport_http::{
    RestDispatchError, RestDispatcher, RestUnsupportedOperation, VerifiedRestSession,
};

use super::super::RestDispatcherImpl;

/// Handler stub: any dispatched request yields the fixed reply.
struct StubHandler;

impl RequestHandler for StubHandler {
    fn handle<'a>(
        &'a self,
        _session: &'a Session,
        _req: &'a [u8],
        _conn: &'a ConnectionServices,
    ) -> HandlerFuture<'a> {
        Box::pin(async move { Ok(vec![0xa0]) })
    }
}

struct Fixture {
    dispatcher: RestDispatcherImpl,
    session: VerifiedRestSession,
}

fn build() -> Fixture {
    let families = SessionFamilyStore::new();
    let holder = HolderSigner::Ed25519(Ed25519Keypair::from_seed(&[0x41; 32]));
    let opened = families
        .open_family(
            NewFamily {
                user_id: [0x02; 16],
                credential_id: String::new(),
                credential_epoch: 1,
                audience: "shamir-db".to_owned(),
                origin: None,
                binding: SessionBindingProfile::new(
                    "tcp".to_owned(),
                    TransportKind::Tcp,
                    BindingMode::TlsExporter,
                    [0; 32],
                ),
                holder: holder.verifying(),
            },
            1,
        )
        .expect("open family");
    let session = VerifiedRestSession {
        session: Arc::new(Session::new(
            [0x02; 16],
            "alice".to_owned(),
            SessionPermissions::new(false, false, Vec::new()),
            TransportKind::Tcp,
            BindingMode::TlsExporter,
            [0; 32],
            1,
        )),
        admission: families.admit(&opened.handle, 1).expect("admit"),
    };
    Fixture {
        dispatcher: RestDispatcherImpl::new(Arc::new(StubHandler)),
        session,
    }
}

fn block_on<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime")
        .block_on(future)
}

fn dispatch(fixture: &Fixture, body: &[u8]) -> Result<Vec<u8>, RestDispatchError> {
    block_on(RestDispatcher::dispatch(
        &fixture.dispatcher,
        &fixture.session,
        7,
        body,
    ))
    .map(|reply| reply.body)
}

fn encode(request: &DbRequest) -> Vec<u8> {
    wire_encode(request).expect("encode request")
}

fn execute(batch: BatchRequest) -> Vec<u8> {
    encode(&DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "default".into(),
        batch,
    })
}

fn refused(operation: RestUnsupportedOperation) -> Result<Vec<u8>, RestDispatchError> {
    Err(RestDispatchError::Unsupported(operation))
}

fn subscribe_batch() -> BatchRequest {
    let source = SubscriptionSource {
        table: TableRef {
            repo: "main".into(),
            table: "users".into(),
        },
        filter: None,
        events: Default::default(),
    };
    let mut queries: TMap<OpSlot, QueryEntry> = Default::default();
    queries.insert(
        OpSlot(0),
        QueryEntry {
            op: BatchOp::Subscribe(SubscribeOp {
                incarnations: false,
                subscribe: vec![source],
                deliver: DeliverMode::Records,
                initial: false,
                from_version: None,
            }),
            return_result: true,
            after: Vec::new(),
            when: None,
            abort_on_skip: false,
        },
    );
    BatchRequest::default()
        .with_id(1)
        .with_name(None)
        .with_transactional(false)
        .with_isolation(None)
        .with_visibility_wait(None)
        .with_durability(None)
        .with_index_visibility(None)
        .with_queries(queries)
        .with_return_all(true)
        .with_return_only(None)
        .with_limits(BatchLimits::default())
        .with_interner_epochs(Default::default())
        .with_scopes(Vec::new())
}

/// `op` two containers deep.
fn nested(op: BatchOp) -> BatchRequest {
    let mut inner = Batch::new();
    inner.op("inner", op);
    let mut middle = Batch::new();
    middle.sub_batch_no_bind("middle", inner.try_build().expect("inner"));
    let mut outer = Batch::new();
    outer.sub_batch_no_bind("outer", middle.try_build().expect("middle"));
    outer.try_build().expect("outer")
}

#[test]
fn ping_dispatches_to_the_handler() {
    let fixture = build();
    assert_eq!(
        dispatch(&fixture, &encode(&DbRequest::Ping)).expect("dispatch ok"),
        vec![0xa0]
    );
}

#[test]
fn credential_and_session_administration_is_unsupported() {
    let fixture = build();
    for request in [
        DbRequest::ListAuthKeys { for_user: None },
        DbRequest::RevokeAuthKey {
            for_user: None,
            kid: "k".into(),
        },
        DbRequest::OpenRestSession {
            authority: "localhost:8443".into(),
        },
        DbRequest::IssueRestNonces { count: 1 },
        DbRequest::Logout {
            other_sessions: false,
        },
        DbRequest::KickSessions {
            user: "bob".into(),
            session: None,
            hmac: Some("00".into()),
        },
    ] {
        assert_eq!(
            dispatch(&fixture, &encode(&request)),
            refused(RestUnsupportedOperation::CredentialAdministration),
            "{request:?}"
        );
    }
}

#[test]
fn user_administration_nested_in_a_batch_is_unsupported() {
    let fixture = build();
    let create = create_user("bob", "correct horse battery staple")
        .hmac("00")
        .build()
        .expect("create_user");
    let grant = grant_role("admin", "bob")
        .hmac("00")
        .build()
        .expect("grant_role");
    for op in [create, grant] {
        assert_eq!(
            dispatch(&fixture, &execute(nested(op))),
            refused(RestUnsupportedOperation::CredentialAdministration)
        );
    }
}

#[test]
fn transactions_are_unsupported() {
    let fixture = build();
    assert_eq!(
        dispatch(
            &fixture,
            &encode(&DbRequest::TxBegin {
                query_version: CURRENT_QUERY_LANG_VERSION,
                db: "default".into(),
                repo: "main".into(),
                isolation: None,
            })
        ),
        refused(RestUnsupportedOperation::Transaction)
    );
}

#[test]
fn garbage_body_is_invalid_request() {
    let fixture = build();
    assert_eq!(
        dispatch(&fixture, &[0xff]),
        Err(RestDispatchError::InvalidRequest)
    );
}

#[test]
fn batch_with_subscribe_op_is_unsupported() {
    let fixture = build();
    assert_eq!(
        dispatch(&fixture, &execute(subscribe_batch())),
        refused(RestUnsupportedOperation::Subscription)
    );
}
