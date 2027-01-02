//! Built-in functions shipped with the engine.

use crate::{FnBatch, FnCtx, FnResult, FunctionError, Params, ShamirFunction};
use async_trait::async_trait;
use shamir_funclib::crypto::{
    acquire_argon2id_permit, argon2id_with_permit, try_acquire_argon2id_permit, Argon2idPermit,
};
use shamir_types::types::value::QueryValue;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;
use std::time::Duration;

#[cfg(test)]
use std::future::Future;
#[cfg(test)]
use std::pin::Pin;
#[cfg(test)]
use std::sync::atomic::AtomicUsize;
#[cfg(test)]
use std::sync::LazyLock;
#[cfg(test)]
use std::task::{Context, Poll};

/// `argon2id(password, salt, [memory_kb, time, parallelism, length]) -> Bin`
///
/// The async, runtime-safe shell around the **single** Argon2id implementation,
/// which lives in `shamir-funclib` (`crypto/argon2id`). The KDF is CPU- and
/// memory-bound, so this wrapper offloads it to `tokio::task::spawn_blocking`
/// — the async runtime's worker threads are never occupied by the hash. The
/// hashing logic, OWASP defaults, and parameter bounds are owned by funclib;
/// this type only decodes the `Params` map, fills defaults, and delegates.
///
/// Parameters:
/// * `password` — `Bin | Str`, required.
/// * `salt` — `Bin | Str`, required (Argon2 requires ≥ 8 bytes).
/// * `memory_kb` — `Int`, optional, default `19456` (19 MiB, OWASP).
/// * `time` — `Int`, optional, default `2`.
/// * `parallelism` — `Int`, optional, default `1`.
/// * `length` — `Int`, optional, default `32` (output bytes).
pub struct Argon2idFunction;

/// OWASP-recommended defaults for an interactive-login Argon2id profile.
/// These mirror `shamir_funclib::crypto`'s constants so the named-param shell
/// and the positional funclib call agree.
const DEFAULT_MEMORY_KB: u32 = 19_456;
const DEFAULT_TIME: u32 = 2;
const DEFAULT_PARALLELISM: u32 = 1;
const DEFAULT_LENGTH: u32 = 32;

const MAX_MEMORY_KB: u32 = 65_536;
const MAX_TIME: u32 = 16;
const MAX_PARALLELISM: u32 = 16;
const MAX_LENGTH: u32 = 256;

/// Matches `WasmLimits::default().wall_clock_deadline`.
pub(crate) const DEFAULT_ARGON2ID_WAIT: Duration = Duration::from_secs(30);

pub(crate) fn map_argon2_join_error(error: tokio::task::JoinError) -> FunctionError {
    if error.is_cancelled() {
        return FunctionError::Cancelled;
    }
    let payload = error.into_panic();
    let message = payload
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| payload.downcast_ref::<&str>().copied())
        .unwrap_or("non-string panic payload");
    FunctionError::Compute(format!("argon2id blocking task panicked: {message}"))
}

fn wait_budget(ctx: &FnCtx) -> Duration {
    match ctx.http_deadline() {
        Some(deadline) => deadline
            .saturating_duration_since(tokio::time::Instant::now())
            .min(DEFAULT_ARGON2ID_WAIT),
        None => DEFAULT_ARGON2ID_WAIT,
    }
}

async fn acquire_with_wait(wait: Duration) -> FnResult<Argon2idPermit> {
    if wait.is_zero() {
        return try_acquire_argon2id_permit()
            .ok_or_else(|| FunctionError::Busy("argon2id concurrency gate is full".into()));
    }
    #[cfg(test)]
    let acquire = TrackedAcquire::new();
    #[cfg(not(test))]
    let acquire = acquire_argon2id_permit();
    match tokio::time::timeout(wait, acquire).await {
        Ok(permit) => Ok(permit),
        Err(_) => Err(FunctionError::Busy(
            "no free argon2id place within the call deadline".into(),
        )),
    }
}

#[cfg(test)]
static TEST_PENDING_WAITERS: AtomicUsize = AtomicUsize::new(0);
#[cfg(test)]
static TEST_WAITER_NOTIFY: LazyLock<tokio::sync::Notify> = LazyLock::new(tokio::sync::Notify::new);

#[cfg(test)]
pub(crate) async fn wait_for_pending_waiters(target: usize) {
    loop {
        let notified = TEST_WAITER_NOTIFY.notified();
        if TEST_PENDING_WAITERS.load(Ordering::Acquire) >= target {
            return;
        }
        notified.await;
    }
}

#[cfg(test)]
struct TrackedAcquire {
    inner: Pin<Box<dyn Future<Output = Argon2idPermit> + Send>>,
    registered: bool,
}

#[cfg(test)]
impl TrackedAcquire {
    fn new() -> Self {
        Self {
            inner: Box::pin(acquire_argon2id_permit()),
            registered: false,
        }
    }
}

#[cfg(test)]
impl Future for TrackedAcquire {
    type Output = Argon2idPermit;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let poll = self.inner.as_mut().poll(cx);
        if poll.is_pending() && !self.registered {
            self.registered = true;
            TEST_PENDING_WAITERS.fetch_add(1, Ordering::AcqRel);
            TEST_WAITER_NOTIFY.notify_waiters();
        }
        poll
    }
}

#[cfg(test)]
impl Drop for TrackedAcquire {
    fn drop(&mut self) {
        if self.registered {
            TEST_PENDING_WAITERS.fetch_sub(1, Ordering::AcqRel);
            TEST_WAITER_NOTIFY.notify_waiters();
        }
    }
}

fn map_scalar_error(code: String) -> FunctionError {
    match code.as_str() {
        "out_of_range" | "bad_params" => FunctionError::BadParam {
            name: "params".into(),
            reason: code,
        },
        other => FunctionError::Compute(other.to_string()),
    }
}

const STATE_PENDING: u8 = 0;
const STATE_STARTED: u8 = 1;
const STATE_CANCELLED: u8 = 2;

struct CancelOnDrop(Arc<AtomicU8>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        let _ = self.0.compare_exchange(
            STATE_PENDING,
            STATE_CANCELLED,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }
}

fn spawn_cancellable<F>(
    args: Vec<QueryValue>,
    permit: Argon2idPermit,
    state: Arc<AtomicU8>,
    work: F,
) -> tokio::task::JoinHandle<FnResult<QueryValue>>
where
    F: FnOnce(&[QueryValue], Argon2idPermit) -> FnResult<QueryValue> + Send + 'static,
{
    tokio::task::spawn_blocking(move || {
        if state
            .compare_exchange(
                STATE_PENDING,
                STATE_STARTED,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            drop(permit);
            return Ok(QueryValue::Null);
        }
        work(&args, permit)
    })
}

pub(crate) async fn call_argon2id_with<F>(
    args: Vec<QueryValue>,
    wait: Duration,
    work: F,
) -> FnResult<QueryValue>
where
    F: FnOnce(&[QueryValue], Argon2idPermit) -> FnResult<QueryValue> + Send + 'static,
{
    let permit = acquire_with_wait(wait).await?;
    let state = Arc::new(AtomicU8::new(STATE_PENDING));
    let _cancel_on_drop = CancelOnDrop(Arc::clone(&state));
    spawn_cancellable(args, permit, state, work)
        .await
        .map_err(map_argon2_join_error)?
}

async fn call_argon2id_with_wait(args: Vec<QueryValue>, wait: Duration) -> FnResult<QueryValue> {
    call_argon2id_with(args, wait, |args, permit| {
        let out = argon2id_with_permit(args, permit).map_err(|e| map_scalar_error(e.code))?;
        match out {
            QueryValue::Bin(b) => Ok(QueryValue::Bin(b)),
            other => Err(FunctionError::Compute(format!(
                "argon2id returned non-Bin value: {other:?}"
            ))),
        }
    })
    .await
}

#[async_trait]
impl ShamirFunction for Argon2idFunction {
    async fn call(&self, ctx: &FnCtx, _batch: &FnBatch, params: &Params) -> FnResult<QueryValue> {
        let password = params.bytes("password")?;
        let salt = params.bytes("salt")?;
        let memory_kb = params.opt_u32("memory_kb")?.unwrap_or(DEFAULT_MEMORY_KB);
        let time = params.opt_u32("time")?.unwrap_or(DEFAULT_TIME);
        let parallelism = params
            .opt_u32("parallelism")?
            .unwrap_or(DEFAULT_PARALLELISM);
        let length = params.opt_u32("length")?.unwrap_or(DEFAULT_LENGTH);

        if memory_kb > MAX_MEMORY_KB
            || time > MAX_TIME
            || parallelism > MAX_PARALLELISM
            || length > MAX_LENGTH
        {
            return Err(FunctionError::BadParam {
                name: "params".into(),
                reason: "out_of_range".into(),
            });
        }

        // Positional argument list for the funclib scalar:
        // (password, salt, memory_kb, time, parallelism, length).
        let args = vec![
            QueryValue::Bin(password),
            QueryValue::Bin(salt),
            QueryValue::Int(memory_kb as i64),
            QueryValue::Int(time as i64),
            QueryValue::Int(parallelism as i64),
            QueryValue::Int(length as i64),
        ];

        call_argon2id_with_wait(args, wait_budget(ctx)).await
    }
}
