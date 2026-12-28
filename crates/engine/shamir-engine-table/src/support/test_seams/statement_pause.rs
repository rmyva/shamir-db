//! #2596 statement pause seam (test-util only): parks a by-condition write's
//! scan INSIDE the statement — at the top of the first scan chunk, BEFORE
//! that chunk's existing deadline check — so a test can expire the
//! interactive-transaction budget at that exact point. The rendezvous is a
//! two-phase barrier: the statement cannot leave the park, and the test
//! cannot advance the clock, before both sides have met — the handler can
//! never silently finish before the rendezvous. After the test releases the
//! pause, the already-present `check_running` re-reads the (now expired)
//! wall-clock deadline and refuses with the typed deadline error, exactly as
//! a real mid-statement expiry would. Never armed outside a
//! `STATEMENT_PAUSE` task-local scope; an unarmed statement skips the pause
//! entirely.

use std::future::Future;
use std::sync::Arc;

use tokio::sync::Barrier;

/// The statement meets the test twice on `barrier`: once when it stops, once
/// to go on after the test has expired the budget.
pub struct StatementPause {
    barrier: Barrier,
}

impl Default for StatementPause {
    fn default() -> Self {
        Self {
            barrier: Barrier::new(2),
        }
    }
}

impl StatementPause {
    /// One pause per statement execution under test.
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Test side: wait until the statement stands parked inside its scan.
    /// The statement is parked between the two barrier phases for the whole
    /// time the test spends here and on the clock advance below.
    pub async fn wait_in_statement(&self) {
        self.barrier.wait().await;
    }

    /// Test side: let the statement go on (the budget is expired by then).
    pub async fn resume_after_expiry(&self) {
        self.barrier.wait().await;
    }
}

tokio::task_local! {
    /// Armed by the server's `tx_execute` (from the handler's test seams)
    /// around the batch future: `Some` parks the statement, `None` is inert.
    static STATEMENT_PAUSE: Option<Arc<StatementPause>>;
}

/// Server side: run `body` with `pause` armed — the first conditional write
/// scan inside it parks once, before its existing deadline check. `None`
/// (seam not armed) runs `body` unchanged.
pub async fn in_statement_pause_scope<F: Future>(
    pause: Option<Arc<StatementPause>>,
    body: F,
) -> F::Output {
    STATEMENT_PAUSE.scope(pause, body).await
}

/// Statement side: park once, until the test has expired the budget and lets
/// the statement go on. One-shot per statement: the scan arms the park only
/// for its first chunk (see `select_rows_for_write`), so later chunks run
/// their own deadline checks unobstructed. Without an armed scope this is a
/// no-op.
pub(crate) async fn pause_here() {
    let pause = STATEMENT_PAUSE
        .try_with(|pause| pause.clone())
        .ok()
        .flatten();
    let Some(pause) = pause else {
        return;
    };
    // First wait: meet the test inside the scan. Second wait: stay parked
    // until the test has expired the budget and released the statement.
    pause.barrier.wait().await;
    pause.barrier.wait().await;
}
