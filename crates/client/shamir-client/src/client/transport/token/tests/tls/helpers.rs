use std::panic::{self, AssertUnwindSafe};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

/// Test-only deterministic xorshift64* PRNG (fixed seeds, reproducible corpus).
pub struct Xorshift(u64);

impl Xorshift {
    pub fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    pub fn fill_bytes(&mut self, out: &mut [u8]) {
        for chunk in out.chunks_mut(8) {
            let bytes = self.next_u64().to_le_bytes();
            chunk.copy_from_slice(&bytes[..chunk.len()]);
        }
    }
}

const WATCHDOG: Duration = Duration::from_secs(2);
const WORKER_STACK: usize = 32 * 1024 * 1024;

pub fn hex_head(bytes: &[u8]) -> String {
    bytes
        .iter()
        .take(128)
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join("")
}

/// Runs `case` on a 32 MiB watchdog worker thread; expiry fails the test with
/// the case name and the input as hex (at most 128 bytes).
/// CAVEAT: a CPU loop that never awaits cannot be preempted by this watchdog;
/// on expiry the worker thread is leaked by design and only the test fails.
/// A panic inside the case is caught, joined and re-raised as a case failure,
/// never misreported as a watchdog timeout.
pub fn run_case(name: &str, input: &[u8], case: impl FnOnce() + Send + 'static) {
    let (tx, rx) = mpsc::channel::<Result<(), String>>();
    let label = name.to_string();
    let head = hex_head(input);
    thread::Builder::new()
        .stack_size(WORKER_STACK)
        .spawn(move || {
            let outcome = panic::catch_unwind(AssertUnwindSafe(case));
            let report = match outcome {
                Ok(()) => Ok(()),
                Err(payload) => Err(match payload.downcast::<String>() {
                    Ok(msg) => *msg,
                    Err(payload) => match payload.downcast::<&'static str>() {
                        Ok(msg) => msg.to_string(),
                        Err(_) => "non-string panic payload".to_string(),
                    },
                }),
            };
            tx.send(report)
                .expect("watchdog channel closed before completion");
        })
        .expect("spawn watchdog worker");
    match rx.recv_timeout(WATCHDOG) {
        Ok(Ok(())) => {}
        Ok(Err(msg)) => panic!("CASE FAILED: {label}: {msg}; input[{head}]"),
        Err(_) => panic!("WATCHDOG expired: case {label}; input[{head}]"),
    }
}
