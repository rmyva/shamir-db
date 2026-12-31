//! A request that stands still until the test lets it go on.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures_util::FutureExt as _;
use tokio::sync::Notify;

use crate::engine::server::jack::listener::Seam;

/// Only a failure waits this long.
const PATIENCE: Duration = Duration::from_secs(60);

#[derive(Clone, Default)]
pub(in crate::engine::server::jack::tests) struct HeldRequest {
    reached: Arc<Notify>,
    go_on: Arc<Notify>,
}

/// The next request stands still at `seam`, later ones pass.
pub(in crate::engine::server::jack::tests) fn hold_next(seam: &Seam) -> HeldRequest {
    let held = HeldRequest::default();
    let (gate, is_open) = (held.clone(), AtomicBool::new(false));
    seam.set(move || {
        let HeldRequest { reached, go_on } = gate.clone();
        let passes = is_open.swap(true, Ordering::SeqCst);
        async move {
            if !passes {
                reached.notify_one();
                go_on.notified().await;
            }
        }
        .boxed()
    });
    held
}

impl HeldRequest {
    /// Wait until the request stands there.
    pub(in crate::engine::server::jack::tests) async fn reached(&self) {
        tokio::time::timeout(PATIENCE, self.reached.notified())
            .await
            .expect("no request came to this point");
    }

    pub(in crate::engine::server::jack::tests) fn let_go(&self) {
        self.go_on.notify_one();
    }
}
