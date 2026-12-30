use std::sync::Arc;

use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::session::Session;
use shamir_query_types::wire::DbRequest;

use super::ShamirDbHandler;

/// #2596 (test-only): the interactive-tx budget seams armed on a handler
/// instance. `tx_execute` wraps the batch future in the matching task-local
/// scopes so they TRAVEL WITH THE FUTURE into the detached mutation worker a
/// write batch is spawned onto (task-locals are not inherited across spawn).
/// Both fields inert (`None` / `false`) is the production baseline. Test-only
/// (not the `test-util` feature): the server reaches the engine-table seam
/// through its dev-dependency, which exists only in test builds.
#[cfg(test)]
#[derive(Default, Clone)]
pub(in crate::engine::db_handler) struct TxBudgetSeams {
    /// Parks the first conditional-write scan chunk inside the admitted
    /// statement (see `shamir_engine_table::StatementPause`).
    pub(in crate::engine::db_handler) statement_pause:
        Option<Arc<shamir_engine_table::StatementPause>>,
    /// Makes the engine's caller-cap deadline read the tokio clock, so the
    /// test's `tokio::time::advance` moves it deterministically.
    pub(in crate::engine::db_handler) tokio_deadline_clock: bool,
}

#[cfg(test)]
impl TxBudgetSeams {
    /// Wrap `fut` in the armed scopes. Unarmed fields stay inert: the engine
    /// clock reads the std baseline, and the statement pause is a no-op.
    pub(in crate::engine::db_handler) async fn run<F: std::future::Future>(
        &self,
        fut: F,
    ) -> F::Output {
        let fut = shamir_db::engine::in_tokio_deadline_clock_scope(self.tokio_deadline_clock, fut);
        shamir_engine_table::in_statement_pause_scope(self.statement_pause.clone(), fut).await
    }
}

type GetRecordIdentityPauseBarriers = (Arc<tokio::sync::Barrier>, Arc<tokio::sync::Barrier>);

#[derive(Default, Clone)]
pub(in crate::engine::db_handler) struct GetRecordIdentityPause(
    Arc<std::sync::Mutex<Option<GetRecordIdentityPauseBarriers>>>,
);

impl GetRecordIdentityPause {
    pub(in crate::engine::db_handler) fn install(
        &self,
        reached: Arc<tokio::sync::Barrier>,
        resume: Arc<tokio::sync::Barrier>,
    ) {
        *self.0.lock().expect("get-record pause mutex poisoned") = Some((reached, resume));
    }

    pub(in crate::engine::db_handler) async fn pause(&self) {
        let pause = self
            .0
            .lock()
            .expect("get-record pause mutex poisoned")
            .take();
        if let Some((reached, resume)) = pause {
            reached.wait().await;
            resume.wait().await;
        }
    }
}

pub(super) type CommitPause = (u64, Arc<tokio::sync::Barrier>, Arc<tokio::sync::Barrier>);

#[derive(Default, Clone)]
pub(in crate::engine::db_handler) struct CreateCursorIdentityPause(
    Arc<std::sync::Mutex<Option<GetRecordIdentityPauseBarriers>>>,
);

impl CreateCursorIdentityPause {
    pub(in crate::engine::db_handler) fn install(
        &self,
        reached: Arc<tokio::sync::Barrier>,
        resume: Arc<tokio::sync::Barrier>,
    ) {
        *self.0.lock().expect("create-cursor pause mutex poisoned") = Some((reached, resume));
    }

    pub(in crate::engine::db_handler) async fn pause(&self) {
        let pause = self
            .0
            .lock()
            .expect("create-cursor pause mutex poisoned")
            .take();
        if let Some((reached, resume)) = pause {
            reached.wait().await;
            resume.wait().await;
        }
    }
}

type BeginPauseBarriers = (Arc<tokio::sync::Barrier>, Arc<tokio::sync::Barrier>);

type FetchIdentityPauseBarriers = GetRecordIdentityPauseBarriers;

#[derive(Default, Clone)]
pub(in crate::engine::db_handler) struct FetchIdentityPause(
    Arc<std::sync::Mutex<Option<FetchIdentityPauseBarriers>>>,
);

impl FetchIdentityPause {
    pub(in crate::engine::db_handler) fn install(
        &self,
        reached: Arc<tokio::sync::Barrier>,
        resume: Arc<tokio::sync::Barrier>,
    ) {
        *self.0.lock().expect("fetch pause mutex poisoned") = Some((reached, resume));
    }

    pub(in crate::engine::db_handler) async fn pause(&self) {
        let pause = self.0.lock().expect("fetch pause mutex poisoned").take();
        if let Some((reached, resume)) = pause {
            reached.wait().await;
            resume.wait().await;
        }
    }
}

/// Deterministic witness + handshake for the `off_worker_if_large` decode
/// offload (`handler/core.rs`). The decode caller inside the `block_in_place`
/// closure marks `entered`, then waits on a condvar until the test probe has
/// ticked at least once AFTER entering the closure and BEFORE the actual
/// decode runs; the probe releases it. "The runtime keeps scheduling inside
/// the offload closure, before the actual decode" is thus a barrier
/// handshake, not a wall-clock tick threshold. The handshake does NOT prove
/// the decode moved to the dedicated blocking pool: `block_in_place` keeps
/// the task on its own converted worker.
#[derive(Default)]
pub(in crate::engine::db_handler) struct DecodeProbe {
    entered: std::sync::atomic::AtomicBool,
    decode_ready: std::sync::Mutex<bool>,
    decode_ready_cv: std::sync::Condvar,
    ticks: std::sync::atomic::AtomicUsize,
    ticks_during_decode: std::sync::atomic::AtomicUsize,
}

impl DecodeProbe {
    /// Called by the test probe once per scheduling turn.
    pub(in crate::engine::db_handler) fn tick(&self) {
        self.ticks.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        if self.entered.load(std::sync::atomic::Ordering::Acquire) {
            let mut ready = self
                .decode_ready
                .lock()
                .expect("decode probe mutex poisoned");
            if !*ready {
                *ready = true;
                self.decode_ready_cv.notify_all();
            }
        }
    }

    /// The decode caller, INSIDE the shared `block_in_place` closure: mark
    /// the branch as taken, wait until the probe has ticked after entering
    /// the closure and before the decode runs, then snapshot the tick count.
    /// Bounded so a regression fails instead of hanging.
    pub(in crate::engine::db_handler) fn enter_and_wait_for_probe_tick(&self) {
        self.entered
            .store(true, std::sync::atomic::Ordering::Release);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let mut ready = self
            .decode_ready
            .lock()
            .expect("decode probe mutex poisoned");
        while !*ready {
            let now = std::time::Instant::now();
            assert!(
                now < deadline,
                "probe never ticked inside the offload closure before the decode"
            );
            let (guard, timeout) = self
                .decode_ready_cv
                .wait_timeout(ready, deadline - now)
                .expect("decode probe mutex poisoned");
            ready = guard;
            if timeout.timed_out() && !*ready {
                panic!("probe never ticked inside the offload closure before the decode");
            }
        }
        self.ticks_during_decode.store(
            self.ticks.load(std::sync::atomic::Ordering::Acquire),
            std::sync::atomic::Ordering::Release,
        );
    }

    /// Whether the offload branch was taken for this handler's decodes.
    pub(in crate::engine::db_handler) fn entered_offload(&self) -> bool {
        self.entered.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Probe ticks observed while the offload closure held the handshake,
    /// i.e. before the actual decode call.
    pub(in crate::engine::db_handler) fn ticks_during_decode(&self) -> usize {
        self.ticks_during_decode
            .load(std::sync::atomic::Ordering::Acquire)
    }
}

#[derive(Default, Clone)]
pub(in crate::engine::db_handler) struct BeginPause {
    state: Arc<std::sync::Mutex<Option<BeginPauseBarriers>>>,
    get_record_identity: GetRecordIdentityPause,
    create_cursor_identity: CreateCursorIdentityPause,
    fetch_identity: FetchIdentityPause,
    fetch_before_state_lock: FetchIdentityPause,
    fetch_before_publish: FetchIdentityPause,
    /// Test-only cumulative count of raw-native-path decoded requests (token
    /// REST and WebSocket decode separately and are not counted). The
    /// production increment compiles out; see the caller in `core.rs`.
    decoded_requests: Arc<std::sync::atomic::AtomicU64>,
    /// Test-only decode-offload witness; `None` unless a test installs one
    /// via `with_decode_offload_probe`. See `DecodeProbe`.
    pub(super) decode_probe: Option<Arc<DecodeProbe>>,
    /// #2596 (test-only): the interactive-tx budget seams. See
    /// [`TxBudgetSeams`].
    #[cfg(test)]
    pub(in crate::engine::db_handler) tx_budget_seams: TxBudgetSeams,
}

impl BeginPause {
    pub(in crate::engine::db_handler) fn install(
        &self,
        reached: Arc<tokio::sync::Barrier>,
        resume: Arc<tokio::sync::Barrier>,
    ) {
        *self.state.lock().expect("begin pause mutex poisoned") = Some((reached, resume));
    }

    pub(in crate::engine::db_handler) async fn pause(&self) {
        let pause = self
            .state
            .lock()
            .expect("begin pause mutex poisoned")
            .take();
        if let Some((reached, resume)) = pause {
            reached.wait().await;
            resume.wait().await;
        }
    }

    /// Counts one decoded raw-native request. Test-only: the only call site
    /// is `#[cfg(test)]`.
    #[cfg(test)]
    pub(in crate::engine::db_handler) fn note_decoded_request(&self) {
        self.decoded_requests
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    /// Reads the raw-native-path decode counter.
    #[cfg(test)]
    pub(in crate::engine::db_handler) fn decoded_request_count(&self) -> u64 {
        self.decoded_requests
            .load(std::sync::atomic::Ordering::Relaxed)
    }
}

impl ShamirDbHandler {
    /// Install this handler instance's decode-offload witness (one per
    /// handler). Used by the `off_worker_if_large` tests.
    #[cfg(test)]
    pub(in crate::engine::db_handler) fn with_decode_offload_probe(
        mut self,
        probe: Arc<DecodeProbe>,
    ) -> Self {
        self.begin_pause.decode_probe = Some(probe);
        self
    }

    /// #2596 (test-only): arm this handler instance's interactive-tx
    /// budget seams (statement pause + tokio-following deadline clock).
    #[cfg(test)]
    pub(in crate::engine::db_handler) fn with_tx_budget_seams(
        mut self,
        seams: TxBudgetSeams,
    ) -> Self {
        self.begin_pause.tx_budget_seams = seams;
        self
    }

    /// Install this handler instance's one-shot pause after GetRecord's pre-check.
    #[cfg(test)]
    pub(in crate::engine::db_handler) fn with_get_record_identity_pause(
        self,
        reached: Arc<tokio::sync::Barrier>,
        resume: Arc<tokio::sync::Barrier>,
    ) -> Self {
        self.begin_pause
            .get_record_identity
            .install(reached, resume);
        self
    }

    /// Pause GetRecord once after its identity pre-check.
    #[cfg(test)]
    pub(in crate::engine::db_handler) async fn get_record_identity_pause(&self) {
        self.begin_pause.get_record_identity.pause().await;
    }

    /// Install this handler instance's one-shot pause after CreateCursor acquires its table.
    #[cfg(test)]
    pub(in crate::engine::db_handler) fn with_create_cursor_identity_pause(
        self,
        reached: Arc<tokio::sync::Barrier>,
        resume: Arc<tokio::sync::Barrier>,
    ) -> Self {
        self.begin_pause
            .create_cursor_identity
            .install(reached, resume);
        self
    }

    /// Pause CreateCursor once after table acquisition and before identity re-check.
    #[cfg(test)]
    pub(in crate::engine::db_handler) async fn create_cursor_identity_pause(&self) {
        self.begin_pause.create_cursor_identity.pause().await;
    }

    /// Install this handler instance's one-shot pause after FetchNext acquires its table.
    #[cfg(test)]
    pub(in crate::engine::db_handler) fn with_fetch_identity_pause(
        self,
        reached: Arc<tokio::sync::Barrier>,
        resume: Arc<tokio::sync::Barrier>,
    ) -> Self {
        self.begin_pause.fetch_identity.install(reached, resume);
        self
    }

    /// Pause FetchNext once after table acquisition and before identity re-check.
    #[cfg(test)]
    pub(in crate::engine::db_handler) async fn fetch_identity_pause(&self) {
        self.begin_pause.fetch_identity.pause().await;
    }

    /// Install a pause after FetchNext lookup and before it acquires cursor state.
    #[cfg(test)]
    pub(in crate::engine::db_handler) fn with_fetch_before_state_lock_pause(
        self,
        reached: Arc<tokio::sync::Barrier>,
        resume: Arc<tokio::sync::Barrier>,
    ) -> Self {
        self.begin_pause
            .fetch_before_state_lock
            .install(reached, resume);
        self
    }

    #[cfg(test)]
    pub(in crate::engine::db_handler) async fn fetch_before_state_lock_pause(&self) {
        self.begin_pause.fetch_before_state_lock.pause().await;
    }

    #[cfg(test)]
    pub(in crate::engine::db_handler) fn with_fetch_before_publish_pause(
        self,
        reached: Arc<tokio::sync::Barrier>,
        resume: Arc<tokio::sync::Barrier>,
    ) -> Self {
        self.begin_pause
            .fetch_before_publish
            .install(reached, resume);
        self
    }

    /// Pause FetchNext once after serialization and before terminal arbitration.
    #[cfg(test)]
    pub(in crate::engine::db_handler) async fn fetch_before_publish_pause(&self) {
        self.begin_pause.fetch_before_publish.pause().await;
    }

    /// Reads the raw-native-path decode counter (test-only reader).
    #[cfg(test)]
    pub(in crate::engine::db_handler) fn decoded_request_count(&self) -> u64 {
        self.begin_pause.decoded_request_count()
    }

    /// Install a one-shot pause before this handler's cursor removal.
    pub(in crate::engine::db_handler) fn with_cursor_remove_pause(
        self,
        id: u64,
        reached: Arc<tokio::sync::Barrier>,
        resume: Arc<tokio::sync::Barrier>,
    ) -> Self {
        self.cursor_registry.with_remove_pause(id, reached, resume);
        self
    }

    /// Install this handler instance's one-shot pause after taking a commit context.
    pub(in crate::engine::db_handler) fn with_commit_handoff_pause(
        self,
        tx_handle: u64,
        reached: Arc<tokio::sync::Barrier>,
        resume: Arc<tokio::sync::Barrier>,
    ) -> Self {
        self.pause_commit(tx_handle, reached, resume);
        self
    }

    /// The same on a handler that is shared already.
    pub(in crate::engine) fn pause_commit(
        &self,
        tx_handle: u64,
        reached: Arc<tokio::sync::Barrier>,
        resume: Arc<tokio::sync::Barrier>,
    ) {
        *self
            .commit_handoff_pause
            .lock()
            .expect("commit pause mutex poisoned") = Some((tx_handle, reached, resume));
    }

    /// Pause the matching commit once, then clear the per-handler seam.
    pub(in crate::engine::db_handler) async fn pause_commit_after_take(&self, tx_handle: u64) {
        let pause = {
            let mut configured = self
                .commit_handoff_pause
                .lock()
                .expect("commit pause mutex poisoned");
            if configured
                .as_ref()
                .is_some_and(|(configured_handle, _, _)| *configured_handle == tx_handle)
            {
                configured.take()
            } else {
                None
            }
        };
        if let Some((_, reached, resume)) = pause {
            reached.wait().await;
            resume.wait().await;
        }
    }
}

impl ShamirDbHandler {
    /// Handle an already decoded request through the native authorization and execution path.
    #[cfg(test)]
    pub(crate) async fn handle_decoded(
        &self,
        session: &Session,
        request: DbRequest,
        conn: &ConnectionServices,
    ) -> Result<Vec<u8>, String> {
        // R4b-1 — compatibility path has no request id; rid callers use the variant below.
        crate::db_handler::subscribe_handler::with_projected_reply_slot(|| {
            self.handle_decoded_with_request_id(session, request, conn, None)
        })
        .await
    }
}
