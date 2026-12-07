use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use std::sync::mpsc;
use std::time::Duration;

pub fn hex_clipped(bytes: &[u8]) -> String {
    let shown = bytes.len().min(128);
    let mut output = String::with_capacity(shown * 2 + 3);
    for byte in &bytes[..shown] {
        output.push_str(&format!("{byte:02x}"));
    }
    if bytes.len() > shown {
        output.push_str("...");
    }
    output
}

type Job = Box<dyn FnOnce() + Send + 'static>;

struct WatchdogWorker {
    sender: mpsc::Sender<Job>,
}

thread_local! {
    // One persistent watchdog worker per caller (test) thread: cases are
    // queued over mpsc and executed sequentially, so thousands of cases do
    // not cost thousands of OS threads. A hung case blocks the worker, the
    // 2-second wait below expires, and the test fails with diagnostics.
    static WATCHDOG: WatchdogWorker = {
        let (sender, receiver) = mpsc::channel::<Job>();
        std::thread::Builder::new()
            .name("hostile-input-watchdog".into())
            .spawn(move || {
                for job in receiver {
                    job();
                }
            })
            .expect("watchdog worker spawn");
        WatchdogWorker { sender }
    };
}

pub fn watch<T, F>(case: &str, input: &[u8], operation: F) -> T
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    let hex = hex_clipped(input);
    let case = case.to_owned();
    WATCHDOG.with(|watchdog| {
        let (sender, receiver) = mpsc::sync_channel(1);
        watchdog
            .sender
            .send(Box::new(move || {
                let _ = sender.send(operation());
            }))
            .expect("watchdog worker alive");
        // The watchdog limits waiting only; it cannot preempt a synchronous CPU loop that never yields.
        receiver
            .recv_timeout(Duration::from_secs(2))
            .unwrap_or_else(|error| {
                panic!("case={case} input_hex={hex} parser watchdog expired: {error}")
            })
    })
}

// Independent of the production parser: takes the two token segments from the
// already-accepted canonical grammar and decodes them directly with the base64
// engine, then compares the resulting 16/32 bytes with the parsed value.
pub fn assert_parsed_matches_segments(
    input: &[u8],
    parsed_id: &[u8; 16],
    parsed_secret: &[u8; 32],
    diagnostic: &str,
) {
    assert_eq!(&input[..5], b"shk1.", "{diagnostic} canonical prefix");
    let id = URL_SAFE_NO_PAD
        .decode(&input[5..27])
        .unwrap_or_else(|error| panic!("{diagnostic} id segment decode failed: {error}"));
    assert_eq!(&id, parsed_id, "{diagnostic} id bytes");
    let secret = URL_SAFE_NO_PAD
        .decode(&input[28..])
        .unwrap_or_else(|error| panic!("{diagnostic} secret segment decode failed: {error}"));
    assert_eq!(
        secret.as_slice(),
        parsed_secret,
        "{diagnostic} secret bytes"
    );
}

// Independent of the production parser: decodes the base64url input text with
// the base64 engine and compares the decoded 16 bytes with the parsed value.
pub fn assert_id_matches_text(input: &[u8], parsed_id: &[u8; 16], diagnostic: &str) {
    let decoded = URL_SAFE_NO_PAD
        .decode(input)
        .unwrap_or_else(|error| panic!("{diagnostic} id decode failed: {error}"));
    assert_eq!(
        decoded.as_slice(),
        parsed_id,
        "{diagnostic} decoded id bytes parsed={:?}",
        parsed_id
    );
}

pub struct XorShift64(u64);

impl XorShift64 {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    pub fn next(&mut self) -> u64 {
        let mut value = self.0;
        value ^= value << 13;
        value ^= value >> 7;
        value ^= value << 17;
        self.0 = value;
        value
    }

    pub fn fill(&mut self, bytes: &mut [u8]) {
        for chunk in bytes.chunks_mut(8) {
            let word = self.next().to_le_bytes();
            let count = chunk.len();
            chunk.copy_from_slice(&word[..count]);
        }
    }
}
