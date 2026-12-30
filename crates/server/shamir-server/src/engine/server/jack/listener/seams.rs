//! What a test changes in the listener.

use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use shamir_transport_jack::{JackLimits, JackServerConfig};

#[derive(Clone, Default)]
pub(in crate::engine::server) struct Seams {
    /// When a request is about to be given to the handler.
    pub(in crate::engine::server::jack) before_handler: Seam,
    /// When the handler has answered and nothing was made of its reply yet.
    pub(in crate::engine::server::jack) after_handler: Seam,
    /// How long the end of the listener waits for what runs, where the limit of
    /// the transport is not to decide.
    pub(in crate::engine::server::jack) drain: Option<Duration>,
}

impl Seams {
    pub(super) fn applied_to(&self, transport: JackServerConfig) -> JackServerConfig {
        let Some(connection_drain_timeout) = self.drain else {
            return transport;
        };
        let limits = JackLimits {
            connection_drain_timeout,
            ..*transport.limits()
        };
        transport.with_limits(limits).expect("limits of a test")
    }
}

type Step = Arc<dyn Fn() -> BoxFuture<'static, ()> + Send + Sync>;

/// A step that each request waits for.
#[derive(Clone, Default)]
pub(in crate::engine::server::jack) struct Seam(Arc<parking_lot::Mutex<Option<Step>>>);

impl Seam {
    pub(in crate::engine::server::jack) fn set(
        &self,
        step: impl Fn() -> BoxFuture<'static, ()> + Send + Sync + 'static,
    ) {
        *self.0.lock() = Some(Arc::new(step));
    }

    pub(in crate::engine::server::jack) async fn wait(&self) {
        let step = self.0.lock().clone();
        if let Some(step) = step {
            step().await;
        }
    }
}
