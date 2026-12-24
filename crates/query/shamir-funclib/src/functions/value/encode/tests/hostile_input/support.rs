//! Shared deterministic helpers: xorshift PRNG, 30 s watchdog worker, bounded
//! hex diagnostics, seed corpus produced by the crate's own `to_json`.

use num_bigint::BigInt;
use rust_decimal::Decimal;
use shamir_types::types::common::{new_map_wc, new_set_wc, TMap, TSet};
use shamir_types::types::value::QueryValue;

/// Deterministic xorshift64 PRNG (std only, fixed seeds, no dependency).
pub(super) struct XorShift(u64);

impl XorShift {
    pub(super) fn new(seed: u64) -> Self {
        Self(seed | 1)
    }

    pub(super) fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    /// ASCII byte (0x00..=0x7f): keeps mutations of ASCII seeds valid UTF-8,
    /// so the differential oracle can run on `&str` inputs.
    pub(super) fn next_ascii(&mut self) -> u8 {
        (self.next_u64() & 0x7f) as u8
    }
}

/// Bounded hex diagnostic: at most the first 128 bytes.
pub(super) fn hex_head(bytes: &[u8]) -> String {
    let head: &[u8] = &bytes[..bytes.len().min(128)];
    let mut out = String::with_capacity(head.len() * 2);
    for b in head {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// Deterministic pseudo-random VALID UTF-8 string: scalar values drawn from
/// the PRNG, surrogate codes re-drawn (`String` cannot hold them). Note the
/// boundary limitation: the public scalar entry points take a
/// `QueryValue::Str`, which IS a Rust `String`
/// (shamir-types/src/types/value.rs), so byte strings that are invalid
/// UTF-8 can never reach either parser; the corpus therefore covers all
/// reachable valid-UTF-8 shapes.
pub(super) fn next_utf8_string(rng: &mut XorShift, len: usize) -> String {
    let mut out = String::new();
    while out.chars().count() < len {
        match char::from_u32(rng.next_u64() as u32 & 0x0010_FFFF) {
            Some(c) => out.push(c),
            None => continue, // surrogate code point: re-draw
        }
    }
    out
}

fn panic_message(payload: Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "non-string panic payload".to_string()
    }
}

/// Run `case` on a dedicated 32 MiB worker thread; a 30 s channel timeout
/// fails the test naming the case and the bounded hex input. Worker panic
/// payloads are caught and re-raised on the test thread with the same case
/// name and hex, so the real failure is never discarded as a timeout. Note
/// plainly: a CPU loop that never awaits cannot be preempted by this
/// watchdog; a timed-out worker leaks by design (std has no thread kill).
pub(super) fn guarded(case: String, input: String, f: impl FnOnce() + Send + 'static) {
    let (tx, rx) = std::sync::mpsc::channel::<Result<(), String>>();
    let hexdump = hex_head(input.as_bytes());
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(move || {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
            let _ = tx.send(outcome.map_err(panic_message));
        })
        .expect("spawn watchdog worker");
    match rx.recv_timeout(std::time::Duration::from_secs(30)) {
        Ok(Ok(())) => {}
        Ok(Err(msg)) => panic!("worker failed: case={case} input_hex={hexdump}: {msg}"),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            panic!("watchdog timeout (30s): case={case} input_hex={hexdump}");
        }
        Err(_) => panic!("worker died without reporting: case={case} input_hex={hexdump}"),
    }
}

pub(super) fn s(text: &str) -> QueryValue {
    QueryValue::Str(text.to_string())
}

/// Seed corpus: JSON texts come ONLY from the crate's own producer
/// (`to_json` = `serde_json::to_string` on typed `QueryValue` values).
pub(super) fn seed_corpus() -> Vec<(String, QueryValue)> {
    let mut map: TMap<String, QueryValue> = new_map_wc(1);
    map.insert("k".to_string(), QueryValue::Int(1));
    let mut set: TSet<QueryValue> = new_set_wc(2);
    set.insert(QueryValue::Int(1));
    set.insert(QueryValue::Str("x".into()));
    let values = vec![
        QueryValue::Null,
        QueryValue::Bool(true),
        QueryValue::Int(-42),
        QueryValue::F64(1.5),
        QueryValue::F64(f64::MAX),
        QueryValue::Str("a\nb\u{7}é".into()),
        QueryValue::Bin(vec![0u8, 255]),
        QueryValue::List(vec![
            QueryValue::Int(1),
            QueryValue::Null,
            QueryValue::Str("x".into()),
        ]),
        QueryValue::Map(map),
        QueryValue::Dec(Decimal::from(125) / Decimal::from(100)),
        QueryValue::Big(BigInt::from(1234567890123456789_u64)),
        QueryValue::Set(set),
    ];
    values
        .into_iter()
        .map(|v| {
            let text = serde_json::to_string(&v).expect("seed serialization");
            (text, v)
        })
        .collect()
}
