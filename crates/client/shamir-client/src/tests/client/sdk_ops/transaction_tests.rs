//! The transaction scope over `Client::for_test` pipes: what a dropped scope
//! and a refused or unknown commit put on the wire next.

use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::{DbRequest, DbResponse, WireFault, WireFaultCode};
use shamir_transport_tcp::framing::write_frame;
use tokio::io::{AsyncReadExt, DuplexStream};

use crate::client::{LifecycleHooks, TestRequestFrame};
use crate::{Client, IsolationLevel, Transaction, TxOpened};

#[test]
fn tx_opened_constructor_preserves_every_reply_field() {
    let opened = TxOpened::new(41, 7, IsolationLevel::Serializable, Some(30), Some(300));
    assert_eq!(opened.tx_handle, 41);
    assert_eq!(opened.snapshot_version, 7);
    assert_eq!(opened.isolation, IsolationLevel::Serializable);
    assert_eq!(opened.idle_timeout_secs, Some(30));
    assert_eq!(opened.lifetime_secs, Some(300));
}

const OPENED: TxOpened = TxOpened::new(41, 1, IsolationLevel::Snapshot, Some(30), Some(300));

struct Peer {
    requests: DuplexStream,
    replies: DuplexStream,
}

impl Peer {
    fn connect() -> (Client, Self) {
        let (client_writer, requests) = tokio::io::duplex(64 * 1024);
        let (replies, client_reader) = tokio::io::duplex(64 * 1024);
        let client = Client::for_test(client_reader, client_writer, LifecycleHooks::default());
        (client, Self { requests, replies })
    }

    async fn request(&mut self) -> (Option<u32>, DbRequest) {
        let mut prefix = [0u8; 4];
        self.requests.read_exact(&mut prefix).await.expect("prefix");
        let mut frame = vec![0; u32::from_be_bytes(prefix) as usize];
        self.requests.read_exact(&mut frame).await.expect("frame");
        let envelope = TestRequestFrame::from_msgpack(&frame).expect("envelope");
        let request = wire_decode(&envelope.req).expect("request");
        (envelope.request_id, request)
    }

    async fn reply(&mut self, rid: Option<u32>, response: DbResponse) {
        let payload = wire_encode(&response).expect("response");
        let frame = rmp_serde::to_vec(&(1u8, rid, serde_bytes::Bytes::new(&payload)))
            .expect("response envelope");
        write_frame(&mut self.replies, &frame).await.expect("reply");
    }

    async fn expect_rollback(&mut self) {
        let (rid, request) = self.request().await;
        let DbRequest::TxRollback { db, tx_handle } = request else {
            panic!("expected a rollback, got {request:?}");
        };
        assert_eq!((db.as_str(), tx_handle), ("db", 41));
        self.reply(rid, DbResponse::TxRolledBack { tx_handle })
            .await;
    }

    async fn expect_ping(&mut self) {
        let (rid, request) = self.request().await;
        assert!(matches!(request, DbRequest::Ping), "{request:?}");
        self.reply(rid, DbResponse::Pong).await;
    }

    async fn refuse_commit(&mut self, code: WireFaultCode) {
        let (rid, request) = self.request().await;
        assert!(
            matches!(request, DbRequest::TxCommit { tx_handle: 41, .. }),
            "{request:?}"
        );
        let fault = Box::new(WireFault::code(code));
        self.reply(rid, DbResponse::Error { fault }).await;
    }
}

#[tokio::test]
async fn tx_begin_preserves_advertised_timing_for_opened_and_scoped_transactions() {
    let (client, mut peer) = Peer::connect();
    let caller = async {
        let opened = client.tx_begin("db", "main", None).await.expect("open");
        assert_eq!(opened.idle_timeout_secs, Some(30));
        assert_eq!(opened.lifetime_secs, Some(300));
        client
            .tx_rollback("db", opened.tx_handle)
            .await
            .expect("rollback");

        let tx = client
            .transaction("db", "main", None)
            .await
            .expect("open transaction");
        assert_eq!(tx.idle_timeout_secs(), Some(30));
        assert_eq!(tx.lifetime_secs(), Some(300));
        drop(tx);
        client.ping().await.expect("ping after opened tx");
    };
    let server = async {
        let (rid, request) = peer.request().await;
        assert!(matches!(request, DbRequest::TxBegin { .. }), "{request:?}");
        peer.reply(
            rid,
            DbResponse::tx_opened(41, 1, "snapshot", Some(30), Some(300)),
        )
        .await;
        peer.expect_rollback().await;

        let (rid, request) = peer.request().await;
        assert!(matches!(request, DbRequest::TxBegin { .. }), "{request:?}");
        peer.reply(
            rid,
            DbResponse::tx_opened(41, 1, "snapshot", Some(30), Some(300)),
        )
        .await;
        peer.expect_rollback().await;
        peer.expect_ping().await;
    };
    tokio::join!(caller, server);
}

#[tokio::test]
async fn legacy_tx_opened_keeps_optional_timing_absent_for_opened_and_scoped_transactions() {
    let (client, mut peer) = Peer::connect();
    let caller = async {
        let opened = client.tx_begin("db", "main", None).await.expect("open");
        assert_eq!(opened.idle_timeout_secs, None);
        assert_eq!(opened.lifetime_secs, None);
        client
            .tx_rollback("db", opened.tx_handle)
            .await
            .expect("rollback");

        let tx = client
            .transaction("db", "main", None)
            .await
            .expect("open transaction");
        assert_eq!(tx.idle_timeout_secs(), None);
        assert_eq!(tx.lifetime_secs(), None);
        drop(tx);
        client.ping().await.expect("ping after legacy tx");
    };
    let server = async {
        let (rid, request) = peer.request().await;
        assert!(matches!(request, DbRequest::TxBegin { .. }), "{request:?}");
        peer.reply(rid, DbResponse::tx_opened(41, 1, "snapshot", None, None))
            .await;
        peer.expect_rollback().await;

        let (rid, request) = peer.request().await;
        assert!(matches!(request, DbRequest::TxBegin { .. }), "{request:?}");
        peer.reply(rid, DbResponse::tx_opened(41, 1, "snapshot", None, None))
            .await;
        peer.expect_rollback().await;
        peer.expect_ping().await;
    };
    tokio::join!(caller, server);
}

#[tokio::test]
async fn a_dropped_scope_is_rolled_back_before_the_next_request() {
    let (client, mut peer) = Peer::connect();
    let caller = async {
        drop(Transaction::new(&client, "db", OPENED));
        client.ping().await.expect("ping");
        client.ping().await.expect("second ping");
    };
    let server = async {
        peer.expect_rollback().await;
        peer.expect_ping().await;
        peer.expect_ping().await;
    };
    tokio::join!(caller, server);
}

#[tokio::test]
async fn an_explicit_rollback_is_not_repeated() {
    let (client, mut peer) = Peer::connect();
    let caller = async {
        let tx = Transaction::new(&client, "db", OPENED);
        tx.rollback().await.expect("rollback");
        client.ping().await.expect("ping");
    };
    let server = async {
        peer.expect_rollback().await;
        peer.expect_ping().await;
    };
    tokio::join!(caller, server);
}

#[tokio::test]
async fn commit_refusals_use_the_request_outcome_before_rolling_back() {
    for (code, unknown) in [
        (WireFaultCode::TxRollbackOnly, false),
        (WireFaultCode::TxNotFound, false),
        (WireFaultCode::TxWrongDb, false),
        (WireFaultCode::AccessDenied, false),
        (WireFaultCode::Timeout, true),
    ] {
        let (client, mut peer) = Peer::connect();
        let caller = async {
            let tx = Transaction::new(&client, "db", OPENED);
            let error = tx.commit(None).await.expect_err("refused");
            assert_eq!(error.is_outcome_unknown(), unknown, "{code:?}: {error}");
            assert!(!error.is_retryable(), "{code:?}: {error}");
            client.ping().await.expect("ping");
        };
        let server = async {
            peer.refuse_commit(code).await;
            if !unknown {
                peer.expect_rollback().await;
            }
            peer.expect_ping().await;
        };
        tokio::join!(caller, server);
    }
}

#[tokio::test]
async fn a_raw_commit_refusal_does_not_prove_the_transaction_has_not_committed() {
    for code in [
        WireFaultCode::TxNotFound,
        WireFaultCode::AccessDenied,
        WireFaultCode::TxWrongDb,
    ] {
        let (client, mut peer) = Peer::connect();
        let caller = async {
            let error = client.tx_commit("db", 41, None).await.expect_err("refused");
            assert!(error.is_outcome_unknown(), "{code:?}: {error}");
            assert!(!error.is_retryable(), "{code:?}: {error}");
            client.ping().await.expect("ping");
        };
        let server = async {
            peer.refuse_commit(code).await;
            peer.expect_ping().await;
        };
        tokio::join!(caller, server);
    }
}

#[tokio::test]
async fn an_unknown_commit_outcome_is_neither_retried_nor_rolled_back() {
    // The server gives the second one for the same commit without a known end.
    for code in [
        WireFaultCode::WalOutcomeUnknown,
        WireFaultCode::WalRequiresReopen,
    ] {
        let (client, mut peer) = Peer::connect();
        let caller = async {
            let tx = Transaction::new(&client, "db", OPENED);
            let error = tx.commit(None).await.expect_err("unknown");
            assert!(error.is_outcome_unknown(), "{error}");
            assert!(!error.is_retryable(), "{error}");
            client.ping().await.expect("ping");
        };
        let server = async {
            peer.refuse_commit(code).await;
            peer.expect_ping().await;
        };
        tokio::join!(caller, server);
    }
}
