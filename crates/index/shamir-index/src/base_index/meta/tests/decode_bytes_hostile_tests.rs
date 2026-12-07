//! Hostile-input tests for `IndexInfo::decode_bytes` (task #2157).
use super::IndexInfo;
use crate::base_index::index_definition::IndexDefinition;
use crate::base_index::index_info_item::IndexInfoItem;
use bincode::ErrorKind;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

const WATCHDOG: Duration = Duration::from_secs(2);
const STACK: usize = 32 * 1024 * 1024;
const RANDOM_CASES: usize = 128;

/// A test-only xorshift PRNG with fixed seeds.
struct Xorshift(u64);
impl Xorshift {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
}

fn context(case: &str, offset: Option<usize>, byte: Option<u8>, input: &[u8]) -> String {
    let mut hex = String::new();
    for value in input.iter().take(128) {
        hex.push_str(&format!("{value:02x}"));
    }
    if input.len() > 128 {
        hex.push_str("...");
    }
    format!(
        "case={case} offset={offset:?} byte={byte:?} len={} hex={hex}",
        input.len()
    )
}

/// A larger worker stack avoids test-worker stack exhaustion; recv_timeout does
/// not preempt a CPU loop that never awaits. Catch panic separately from expiry.
fn run_case(label: &str, detail: String, worker: impl FnOnce() + Send + 'static) {
    let label = label.to_string();
    let (tx, rx) = mpsc::channel();
    let handle = thread::Builder::new()
        .stack_size(STACK)
        .spawn(move || {
            let result = catch_unwind(AssertUnwindSafe(worker));
            tx.send(result.map_err(|_| ()))
                .expect("watchdog receiver remains alive until worker reports");
        })
        .expect("spawn hostile decoder worker");
    match rx.recv_timeout(WATCHDOG) {
        Ok(Ok(())) => handle.join().expect("decoder worker join"),
        Ok(Err(())) => panic!("decoder worker panicked: {label}; {detail}"),
        Err(mpsc::RecvTimeoutError::Disconnected) => panic!("decoder worker disconnected: {label}; {detail}"),
        Err(mpsc::RecvTimeoutError::Timeout) => panic!("2-second watchdog expired: {label}; {detail}; CPU loops that never await cannot be preempted"),
    }
}

fn refusal(label: &str, detail: &str, bytes: &[u8], err: &ErrorKind) {
    assert!(
        matches!(
            err,
            ErrorKind::Io(_)
                | ErrorKind::InvalidUtf8Encoding(_)
                | ErrorKind::InvalidBoolEncoding(_)
                | ErrorKind::InvalidCharEncoding
                | ErrorKind::InvalidTagEncoding(_)
                | ErrorKind::SizeLimit
                | ErrorKind::Custom(_)
        ),
        "expected typed bincode refusal: {label}; {detail}; {}",
        context(label, None, None, bytes)
    );
}

fn seed() -> (IndexInfo, Vec<u8>) {
    let info = IndexInfo::from_definitions([
        IndexDefinition::new(11, vec![IndexInfoItem::new(vec![1, 2, 3])]),
        IndexDefinition::new(4242, Vec::new()),
    ]);
    let bytes = bincode::serialize(&info).expect("crate encoder seed");
    (info, bytes)
}

#[test]
fn accepted_seed_roundtrip_canonical_and_trailing_bytes_finding() {
    let (expected, bytes) = seed();
    let detail = context("accepted_seed", None, None, &bytes);
    run_case("accepted_seed", detail.clone(), move || {
        let decoded = IndexInfo::decode_bytes(&bytes).expect("valid crate-encoded seed");
        assert_eq!(decoded, expected, "{detail}");
        assert_eq!(
            bincode::serialize(&decoded).expect("re-encode"),
            bytes,
            "{detail}"
        );
    });
    let (expected, bytes) = seed();
    let mut trailing = bytes.clone();
    trailing.push(0xff);
    let detail = context("trailing_bytes", Some(bytes.len()), Some(0xff), &trailing);
    run_case("trailing_bytes", detail.clone(), move || {
        let decoded = IndexInfo::decode_bytes(&trailing).expect("current trailing-byte behavior");
        assert_eq!(decoded, expected, "trailing bytes ignored; {detail}");
    });
}

/// RED ORACLE (suspected production defect, kept red on purpose): when the
/// current shape fails, `decode_bytes` retries the pre-`state` legacy shape,
/// and bincode carries no shape tag. CI shows the 88-byte prefix of the
/// 96-byte two-definition seed accepted through that fallback ("prefix
/// accepted (2 defs)") instead of refused as truncated. A truncated record
/// must be refused, never reinterpreted.
#[test]
fn empty_and_proper_prefixes_refuse() {
    let (_, bytes) = seed();
    for cut in 0..bytes.len() {
        let input = bytes[..cut].to_vec();
        let detail = context("proper_prefix", Some(cut), None, &input);
        run_case(
            "proper_prefix",
            detail.clone(),
            move || match IndexInfo::decode_bytes(&input) {
                Ok(value) => panic!("prefix accepted ({} defs); {detail}", value.len()),
                Err(err) => refusal("proper_prefix", &detail, &input, &err),
            },
        );
    }
}

/// RED ORACLE (suspected production defect, kept red on purpose): the record
/// has no checksum and `trailing_bytes` above pins that trailing bytes are
/// ignored. CI shows the replacement of the first count byte with 0x00
/// accepted as an EMPTY definition list (`indexes: []`) with the remaining 88
/// bytes ignored: one damaged byte silently drops every index definition.
/// An accepted mutation must keep the definitions or be refused.
#[test]
fn deterministic_replacements_and_random_mutations() {
    let (seed_value, bytes) = seed();
    for offset in 0..bytes.len() {
        for byte in [0x00, 0xff, 0x7f, 0x80] {
            if bytes[offset] == byte {
                continue;
            }
            let mut input = bytes.clone();
            input[offset] = byte;
            let detail = context("replacement", Some(offset), Some(byte), &input);
            let expected = seed_value.clone();
            run_case(
                "replacement",
                detail.clone(),
                move || match IndexInfo::decode_bytes(&input) {
                    Ok(value) => assert_eq!(
                        value, expected,
                        "accepted mutation changed definition; {detail}"
                    ),
                    Err(err) => refusal("replacement", &detail, &input, &err),
                },
            );
        }
    }
    for n in 0..RANDOM_CASES {
        let mut input = bytes.clone();
        let mut rng = Xorshift(0x2157_f00d_d1ce_b00b ^ n as u64);
        let offset = (rng.next() as usize) % input.len();
        let byte = (rng.next() & 255) as u8;
        if input[offset] == byte {
            input[offset] ^= 1;
        }
        let byte = input[offset];
        let detail = context("random_replacement", Some(offset), Some(byte), &input);
        let expected = seed_value.clone();
        run_case(
            "random_replacement",
            detail.clone(),
            move || match IndexInfo::decode_bytes(&input) {
                Ok(value) => assert_eq!(
                    value, expected,
                    "accepted mutation changed definition; {detail}"
                ),
                Err(err) => refusal("random_replacement", &detail, &input, &err),
            },
        );
    }
}

#[test]
fn parsed_map_count_mutations_refuse_or_preserve_exact_value() {
    let (expected, bytes) = seed();
    // bincode 1.3.3's default fixint BTreeMap layout starts with an 8-byte
    // little-endian u64 sequence count. The header is parsed, not scanned.
    assert!(bytes.len() >= 8, "seed must contain bincode count header");
    let original = u64::from_le_bytes(bytes[..8].try_into().expect("count header"));
    assert_eq!(original as usize, expected.len(), "writer count mismatch");
    for count in [u64::MAX, bytes.len() as u64 + 1, u32::MAX as u64] {
        if count == original {
            continue;
        }
        let mut input = bytes.clone();
        input[..8].copy_from_slice(&count.to_le_bytes());
        let detail = context("inflated_map_count", Some(0), Some(input[0]), &input);
        let expected = expected.clone();
        run_case(
            "inflated_map_count",
            detail.clone(),
            move || match IndexInfo::decode_bytes(&input) {
                Ok(value) => assert_eq!(value, expected, "count mutation changed value; {detail}"),
                Err(err) => refusal("inflated_map_count", &detail, &input, &err),
            },
        );
    }
}

// No legacy seed is fabricated: repository evidence only provides a test-local
// `LegacyDefinition` serializer in index_info_tests.rs, not a crate-owned writer.
