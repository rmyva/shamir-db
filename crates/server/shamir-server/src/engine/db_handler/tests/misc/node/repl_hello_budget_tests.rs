use shamir_connect::common::time::UnixNanos;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::session::{Session, SessionPermissions};
use shamir_db::access::{principal64, Actor};
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::ShamirDb;
use shamir_query_types::wire::preflight::encode_reply;
use shamir_query_types::wire::repl::{ReplRequest, ReplResponse, REPL_CAP_IDENTITY_FENCE};
use shamir_query_types::wire::{DbResponse, WireFaultCode};
use shamir_sync::connection::with_reply_room;

use crate::db_handler::handler::ShamirDbHandler;

async fn hello_handler() -> (ShamirDbHandler, Session) {
    let db = ShamirDb::init_memory().await.expect("init db");
    let owner = Actor::User(principal64([0xAC; 16]));
    db.create_db_as("app", owner.clone())
        .await
        .expect("create db");
    db.add_repo_as(
        "app",
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("items")),
        owner,
    )
    .await
    .expect("create repo");

    let session = Session::new(
        [0xAC; 16],
        "alice".into(),
        SessionPermissions::new(false, true, vec!["read_write".into()]),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0u8; 32],
        UnixNanos::now().as_u64(),
    );
    (ShamirDbHandler::new(std::sync::Arc::new(db)), session)
}

async fn hello(handler: &ShamirDbHandler, session: &Session, room: usize) -> ReplResponse {
    with_reply_room(
        room,
        handler.handle_repl(
            session,
            ReplRequest::Hello {
                proto_ver: 1,
                node_id: "follower".into(),
                capabilities: Some(vec![REPL_CAP_IDENTITY_FENCE.to_owned()]),
            },
        ),
    )
    .await
}

/// Exercise the production Hello handler and the shared stream-reply policy:
/// the exact body boundary fits, while an over-bound body is refused by the
/// common ResultTooLarge path. Independent entry lengths still cut off a Hello
/// whose entries alone cannot fit before the full list is built.
#[tokio::test]
async fn hello_uses_shared_reply_room_at_the_boundary_and_on_overflow() {
    let (handler, session) = hello_handler().await;
    let response = hello(&handler, &session, usize::MAX).await;
    let ReplResponse::Hello { repos, .. } = &response else {
        panic!("expected Hello, got {response:?}");
    };
    assert!(
        !repos.is_empty(),
        "the identity-capable Hello must advertise a repo"
    );
    let encoded = encode_reply(&DbResponse::Repl(response.clone())).expect("Hello encodes");
    let exact_size = encoded.len();

    let exact = hello(&handler, &session, exact_size).await;
    assert!(matches!(&exact, ReplResponse::Hello { .. }));
    let exact_bytes = encode_reply(&DbResponse::Repl(exact)).expect("boundary Hello encodes");
    assert_eq!(exact_bytes.len(), exact_size);

    let one_short = hello(&handler, &session, exact_size - 1).await;
    assert!(matches!(&one_short, ReplResponse::Hello { .. }));
    let one_short_bytes = encode_reply(&DbResponse::Repl(one_short)).expect("Hello encodes");
    assert_eq!(one_short_bytes.len(), exact_size);
    assert!(one_short_bytes.len() > exact_size - 1);

    let lower_bound = repos
        .iter()
        .map(|repo| encode_reply(repo).expect("repo info encodes").len())
        .sum::<usize>();
    assert!(lower_bound > 0);
    assert!(
        lower_bound < exact_size,
        "entry lengths omit reply overhead"
    );
    let lower_bound_response = hello(&handler, &session, lower_bound).await;
    assert!(matches!(&lower_bound_response, ReplResponse::Hello { .. }));
    let lower_bound_bytes =
        encode_reply(&DbResponse::Repl(lower_bound_response)).expect("Hello encodes");
    assert_eq!(lower_bound_bytes.len(), exact_size);
    assert!(lower_bound_bytes.len() > lower_bound);

    let early_room = lower_bound - 1;
    assert!(
        exact_size > early_room,
        "the actual Hello body exceeds early room"
    );
    let early_cutoff = hello(&handler, &session, early_room).await;
    let early_cutoff_bytes =
        encode_reply(&DbResponse::Repl(early_cutoff.clone())).expect("cutoff response encodes");
    assert!(early_cutoff_bytes.len() <= early_room);
    assert!(matches!(
        early_cutoff,
        ReplResponse::Error {
            fault_code: WireFaultCode::ResultTooLarge,
            ..
        }
    ));
}
