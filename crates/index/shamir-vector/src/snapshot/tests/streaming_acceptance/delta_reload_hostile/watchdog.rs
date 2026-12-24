//! Per-case 30-second watchdog with capped hex diagnostics.
//!
//! LIMITATION (stated plainly): a synchronous CPU loop that never awaits
//! cannot be preempted by this watchdog. `tokio::time::timeout` only fires
//! between polls of the awaited future; a `spawn_blocking` closure or a
//! recursive parser stuck in pure CPU keeps its thread alive past expiry —
//! the test fails with the diagnostic below while the stuck thread leaks.

#![cfg(test)]

use std::future::Future;
use std::time::Duration;

const CASE_WATCHDOG: Duration = Duration::from_secs(30);
const HEX_CAP: usize = 128;

pub(super) fn hex_head(input: &[u8]) -> String {
    let hex: Vec<String> = input
        .iter()
        .take(HEX_CAP)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("len={} hex={}", input.len(), hex.join(""))
}

pub(super) async fn run_case<F, T>(case: &str, input: &[u8], fut: F) -> T
where
    F: Future<Output = T>,
{
    match tokio::time::timeout(CASE_WATCHDOG, fut).await {
        Ok(value) => value,
        Err(_) => panic!(
            "watchdog expired (30s): case={case} input={}",
            hex_head(input)
        ),
    }
}
