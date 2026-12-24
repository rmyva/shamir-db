//! Case runner: per-case 30-second watchdog and failure diagnostics.
//!
//! NOTE: the watchdog is a `tokio::time::timeout` around an awaitable
//! future. A CPU-bound loop that never awaits CANNOT be preempted by it —
//! the timer only fires between await points.

use std::future::Future;
use std::time::Duration;

/// Diagnostic head for a failing case: name, offset, byte and input head.
#[must_use]
pub fn diag(name: &str, offset: usize, byte: u8, input: &[u8]) -> String {
    format!(
        "case={name} offset={offset} byte=0x{byte:02x} input[:128]={}",
        hex_head(input)
    )
}

/// Input rendered as hex, truncated to 128 bytes.
#[must_use]
pub fn hex_head(input: &[u8]) -> String {
    let head: Vec<String> = input.iter().take(128).map(|b| format!("{b:02x}")).collect();
    let cut = if input.len() > 128 {
        " …(truncated)"
    } else {
        ""
    };
    format!("[{}]{cut}", head.join(" "))
}

/// Runs one case under a 30-second watchdog; expiry fails the test with the
/// pre-rendered diagnostics.
///
/// # Panics
/// On watchdog expiry (with diagnostics) or when the closure panics.
pub async fn run_case<T>(diag: String, case: impl Future<Output = T>) -> T {
    match tokio::time::timeout(Duration::from_secs(30), case).await {
        Ok(value) => value,
        Err(_elapsed) => panic!("watchdog (30s) expired: {diag}"),
    }
}
