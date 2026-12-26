//! The compile gate: bounds concurrent compiles and caps admitted compile time.

use crate::runtime::error::{FnResult, FunctionError};
use crate::wasm::admission::AdmissionPolicy;
use crate::wasm::engine::WasmEngine;
use std::sync::Arc;
use tokio::sync::OwnedSemaphorePermit;

/// An acquired compile-gate permit, still bound to its engine.
///
/// Opaque to callers: the permit is alive for as long as the value exists and
/// its `run` (or one of the source-service methods) keeps it — including the
/// fixed-stack worker spawned inside the job, which moves the underlying
/// [`OwnedSemaphorePermit`] onward so the Drop point is the worker's real exit.
pub struct CompileGatePermit {
    pub(in crate::wasm) engine: Arc<WasmEngine>,
    pub(in crate::wasm) permit: OwnedSemaphorePermit,
}

impl CompileGatePermit {
    /// The engine whose gate issued this permit.
    pub(in crate::wasm) fn engine(&self) -> &Arc<WasmEngine> {
        &self.engine
    }

    /// Dispatches `job` on the compile thread under this already-acquired
    /// permit. The permit is owned by the job frame; a job that moves it into
    /// a worker thread keeps it alive until that worker exits. Under
    /// [`AdmissionPolicy::Admission`] the join is capped by its own
    /// `AdmissionLimits::max_compile_time` budget (independent of the permit
    /// wait's budget); under [`AdmissionPolicy::Load`] the join has no time cap.
    pub(in crate::wasm) async fn run<F, T>(self, policy: &AdmissionPolicy, job: F) -> FnResult<T>
    where
        F: FnOnce(OwnedSemaphorePermit) -> FnResult<T> + Send + 'static,
        T: Send + 'static,
    {
        let permit = self.permit;
        #[cfg(test)]
        let engine = self.engine;
        #[cfg(test)]
        let probe_engine = Arc::clone(&engine);
        let handle = tokio::task::spawn_blocking(move || {
            #[cfg(test)]
            {
                let permits = probe_engine.compile_permits();
                let capacity = probe_engine
                    .admission_limits()
                    .max_concurrent_compiles
                    .max(1);
                probe_engine
                    .faults()
                    .enter_compile(capacity - permits.available_permits());
            }
            job(permit)
        });
        let joined = match policy {
            AdmissionPolicy::Admission(limits) => {
                match tokio::time::timeout(limits.max_compile_time, handle).await {
                    Ok(joined) => joined,
                    Err(_) => {
                        return Err(FunctionError::Compute(format!(
                            "wasm admission: the compile exceeded the compile time cap of {:?}; the module is rejected",
                            limits.max_compile_time
                        )));
                    }
                }
            }
            AdmissionPolicy::Load => handle.await,
        };
        joined.map_err(|e| FunctionError::Compute(format!("blocking compile join failure: {e}")))?
    }
}

/// Waits for one of the engine's compile permits.
///
/// Under [`AdmissionPolicy::Admission`] the wait has its own
/// `AdmissionLimits::max_compile_time` budget, independent of the join cap
/// applied later by [`CompileGatePermit::run`]; on expiry the call returns
/// an error and no permit was granted. Under [`AdmissionPolicy::Load`]
/// there is no time cap.
///
/// The doc of [`run_gated_compile`] describes the two caps together.
pub(in crate::wasm) async fn acquire_compile_permit(
    engine: &Arc<WasmEngine>,
    policy: &AdmissionPolicy,
) -> FnResult<CompileGatePermit> {
    let acquire = Arc::clone(engine.compile_permits()).acquire_owned();
    let permit = match policy {
        AdmissionPolicy::Admission(limits) => {
            match tokio::time::timeout(limits.max_compile_time, acquire).await {
                Ok(owned) => owned,
                Err(_) => {
                    return Err(FunctionError::Compute(format!(
                        "wasm admission: no compile permit within the compile time cap of {:?}; the module is rejected",
                        limits.max_compile_time
                    )));
                }
            }
        }
        AdmissionPolicy::Load => acquire.await,
    }
    .map_err(|e| FunctionError::Compute(format!("compile gate closed: {e}")))?;
    Ok(CompileGatePermit {
        engine: Arc::clone(engine),
        permit,
    })
}

/// Runs a blocking compile job under the engine's compile semaphore.
///
/// Under [`AdmissionPolicy::Admission`] the wait for the permit and the join
/// of the job are each capped by their own `max_compile_time` budget (two
/// independent caps, not one shared deadline). On expiry the call returns an
/// error but the job cannot be cancelled and finishes in the background (the
/// structural caps are the real bound on its work); a job that holds the
/// permit in its own worker keeps it until that worker's real exit (see
/// `gate::lang_compile`). Under [`AdmissionPolicy::Load`] there is no time
/// cap, the semaphore still applies.
///
/// The acquire half of this pair is public through
/// [`crate::wasm::engine::WasmEngine::acquire_compile_permit`].
pub(in crate::wasm) async fn run_gated_compile<F, T>(
    engine: &Arc<WasmEngine>,
    policy: &AdmissionPolicy,
    job: F,
) -> FnResult<T>
where
    F: FnOnce(OwnedSemaphorePermit) -> FnResult<T> + Send + 'static,
    T: Send + 'static,
{
    acquire_compile_permit(engine, policy)
        .await?
        .run(policy, job)
        .await
}
