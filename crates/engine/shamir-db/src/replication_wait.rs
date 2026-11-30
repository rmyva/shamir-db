use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::Notify;
use tokio::time::{sleep_until, Instant as TokioInstant};

pub struct PullWaitConfig<'a> {
    notify: Arc<Notify>,
    deadline: Instant,
    dwell: Duration,
    fallback: Duration,
    lag_burst: &'a [Duration],
    burst_started: Option<TokioInstant>,
    burst_step: usize,
}

impl<'a> PullWaitConfig<'a> {
    pub fn new(
        notify: Arc<Notify>,
        deadline: Instant,
        dwell: Duration,
        fallback: Duration,
        lag_burst: &'a [Duration],
    ) -> Self {
        Self {
            notify,
            deadline,
            dwell,
            fallback,
            lag_burst,
            burst_started: None,
            burst_step: 0,
        }
    }
}

pub enum PullWaitStep<T> {
    Page(T),
    Retry,
    Deadline(T),
}

pub async fn wait_page_step<T, E, F, Fut, IsEmpty>(
    config: &mut PullWaitConfig<'_>,
    mut read_page: F,
    is_empty: IsEmpty,
) -> Result<PullWaitStep<T>, E>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, E>>,
    IsEmpty: Fn(&T) -> bool,
{
    let notified = Arc::clone(&config.notify).notified_owned();
    tokio::pin!(notified);
    notified.as_mut().enable();

    let page = read_page().await?;
    if !is_empty(&page) {
        return Ok(PullWaitStep::Page(page));
    }
    let deadline = TokioInstant::from_std(config.deadline);
    let now = TokioInstant::now();
    if now >= deadline {
        return Ok(PullWaitStep::Deadline(page));
    }

    let burst_started = config.burst_started;
    let (wake_at, end_burst) = if let Some(started) = burst_started {
        let dwell_end = (started + config.dwell).min(deadline);
        let mut offset = Duration::ZERO;
        let mut target = None;
        for (index, step) in config.lag_burst.iter().enumerate().skip(config.burst_step) {
            offset += *step;
            let at = (started + offset).min(dwell_end);
            if at > now {
                config.burst_step = index + 1;
                target = Some(at);
                break;
            }
        }
        let at = target.unwrap_or(dwell_end);
        (at, at >= dwell_end)
    } else {
        ((now + config.fallback).min(deadline), false)
    };

    enum WaitOutcome {
        Deadline,
        Wake,
        Timer,
    }
    let result = if burst_started.is_some() {
        tokio::select! {
            biased;
            () = sleep_until(deadline) => WaitOutcome::Deadline,
            () = sleep_until(wake_at) => WaitOutcome::Timer,
        }
    } else {
        tokio::select! {
            biased;
            () = sleep_until(deadline) => WaitOutcome::Deadline,
            () = &mut notified => WaitOutcome::Wake,
            () = sleep_until(wake_at) => WaitOutcome::Timer,
        }
    };
    match result {
        WaitOutcome::Deadline => Ok(PullWaitStep::Deadline(page)),
        WaitOutcome::Wake => {
            config.burst_started = Some(TokioInstant::now());
            config.burst_step = 0;
            Ok(PullWaitStep::Retry)
        }
        WaitOutcome::Timer => {
            if end_burst {
                config.burst_started = None;
                config.burst_step = 0;
            }
            Ok(PullWaitStep::Retry)
        }
    }
}

#[cfg(test)]
#[path = "replication_wait/tests/mod.rs"]
mod tests;
