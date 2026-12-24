use std::panic::resume_unwind;
use std::sync::mpsc;
use std::time::Duration;

pub fn hex_prefix(bytes: &[u8]) -> String {
    bytes
        .iter()
        .take(128)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// 30-second per-case watchdog. A CPU-bound body that never awaits and never
/// returns cannot be preempted; the case thread is abandoned and the failure
/// names the case and input instead.
pub fn guarded<T: Send + 'static>(
    case: String,
    input: &[u8],
    body: impl FnOnce() -> T + Send + 'static,
) -> T {
    let (sender, receiver) = mpsc::channel();
    let handle = std::thread::spawn(move || {
        let value = body();
        sender.send(()).ok();
        value
    });
    match receiver.recv_timeout(Duration::from_secs(30)) {
        Ok(()) => handle
            .join()
            .unwrap_or_else(|payload| resume_unwind(payload)),
        Err(mpsc::RecvTimeoutError::Timeout) => {
            panic!("watchdog expired: {case}; input={}", hex_prefix(input))
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => handle
            .join()
            .unwrap_or_else(|payload| resume_unwind(payload)),
    }
}
