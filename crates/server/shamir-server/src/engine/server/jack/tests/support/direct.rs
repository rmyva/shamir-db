//! The requests of one key without a transport.

use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;

use serde_json::Value;
use shamir_connect::common::crypto::Ed25519Keypair;
use shamir_server_security::jack_key_id;
use shamir_transport_jack::{JackDispatchError, JackReply};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use super::{seed_of, JackServer};
use crate::engine::server::jack::identity::{DirectoryKeys, KeySessions};
use crate::engine::server::jack::request::{Call, FlowLimits, RequestFlow};

/// Where the requests come from.
pub(in crate::engine::server::jack::tests) const PEER: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

/// The requests of alice without a transport: the test takes its place.
pub(in crate::engine::server::jack::tests) struct Direct {
    pub(in crate::engine::server::jack::tests) server: JackServer,
    pub(in crate::engine::server::jack::tests) sessions: Arc<KeySessions>,
    pub(in crate::engine::server::jack::tests) keys: Arc<DirectoryKeys>,
    pub(in crate::engine::server::jack::tests) flow: Arc<RequestFlow>,
    pub(in crate::engine::server::jack::tests) key_id: String,
}

impl Direct {
    pub(in crate::engine::server::jack::tests) async fn start() -> Self {
        let server = JackServer::start().await;
        server.caller("alice", false).await;
        let services = server.services.clone();
        let keys = Arc::new(DirectoryKeys::new(
            Arc::clone(&services.user_dir),
            Arc::clone(&services.audit),
        ));
        let sessions = Arc::new(KeySessions::new(services.clone(), "test", u64::MAX));
        let limits = FlowLimits {
            reply_bytes: 64 * 1024,
            batch_operations: 100,
        };
        let flow = RequestFlow::new(services, Arc::clone(&keys), Arc::clone(&sessions), limits);
        let public_key = Ed25519Keypair::from_seed(&seed_of("alice")).public_bytes();
        Self {
            server,
            sessions,
            keys,
            flow: Arc::new(flow),
            key_id: jack_key_id(&public_key),
        }
    }

    /// Run a request to its end.
    pub(in crate::engine::server::jack::tests) async fn try_call(
        &self,
        request: &str,
    ) -> Result<JackReply, JackDispatchError> {
        let (to_transport, answer) = oneshot::channel();
        let call = Call {
            key_id: self.key_id.clone(),
            peer: PEER,
            arguments: request.as_bytes().to_vec(),
        };
        let run = Arc::clone(&self.flow).run(call, CancellationToken::new(), to_transport);
        self.server.run(run).await;
        answer.await.expect("an answer")
    }

    /// A reply that waits for what the transport says.
    pub(in crate::engine::server::jack::tests) async fn call(&self, request: &str) -> JackReply {
        self.try_call(request).await.expect("a reply")
    }

    /// A request whose reply the caller gets.
    pub(in crate::engine::server::jack::tests) async fn ask(&self, request: &str) -> Value {
        let JackReply { json, receipt } = self.call(request).await;
        receipt.expect("a receipt").delivered();
        serde_json::from_slice(&json).expect("JSON")
    }

    /// A request whose reply is lost.
    pub(in crate::engine::server::jack::tests) async fn lose(&self, request: &str) {
        drop(self.call(request).await);
    }
}
