//! Hostile-input tests for `IndexInfo::decode_bytes` (task #2157).
//!
//! The decoder accepts only this crate's postcard framing
//! (`[magic "SDBI"][family][version][postcard]`, see `crate::durable_family`).
//! Seeds come from the crate's own producer `IndexInfo::encode_bytes`; the
//! pre-migration blobs are pinned as unframed payloads (no magic, no family,
//! no version) and every one of them must be refused.
use super::IndexInfo;
use crate::base_index::index_definition::IndexDefinition;
use crate::base_index::index_info_item::IndexInfoItem;
use crate::durable_family::FAMILY_HEADER_BYTES;
use shamir_storage::error::DbError;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

const WATCHDOG: Duration = Duration::from_secs(30);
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

fn hex_head(bytes: &[u8]) -> String {
    let mut hex = String::new();
    for value in bytes.iter().take(128) {
        hex.push_str(&format!("{value:02x}"));
    }
    if bytes.len() > 128 {
        hex.push_str("...");
    }
    hex
}

fn context(case: &str, offset: Option<usize>, byte: Option<u8>, input: &[u8]) -> String {
    format!(
        "case={case} offset={offset:?} byte={byte:?} len={} hex={}",
        input.len(),
        hex_head(input)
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
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            panic!("decoder worker disconnected: {label}; {detail}")
        }
        Err(mpsc::RecvTimeoutError::Timeout) => panic!(
            "30-second watchdog expired: {label}; {detail}; CPU loops that never await \
             cannot be preempted"
        ),
    }
}

/// Every refusal must be the typed store-level codec error, never a panic and
/// never a different variant.
fn refusal(label: &str, detail: &str, bytes: &[u8], err: &DbError) {
    assert!(
        matches!(err, DbError::Codec(_)),
        "expected DbError::Codec refusal: {label}; {detail}; {}; got {err}",
        context(label, None, None, bytes)
    );
}

fn seed() -> (IndexInfo, Vec<u8>) {
    let info = IndexInfo::from_definitions([
        IndexDefinition::new(11, vec![IndexInfoItem::new(vec![1, 2, 3])]),
        IndexDefinition::new(4242, Vec::new()),
    ]);
    let bytes = info.encode_bytes().expect("crate encoder seed").to_vec();
    (info, bytes)
}

/// LEB128 varint, the length encoding postcard uses for every collection and
/// string. Test-only: it builds hostile declared lengths, never an expected
/// payload.
fn varint(mut value: u64) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return out;
        }
        out.push(byte | 0x80);
    }
}

/// Replaces the payload's leading declared collection count with `count`.
fn set_declared_count(seed: &[u8], count: u64) -> Vec<u8> {
    let mut input = seed[..FAMILY_HEADER_BYTES].to_vec();
    input.extend_from_slice(&varint(count));
    input.extend_from_slice(&seed[FAMILY_HEADER_BYTES + 1..]);
    input
}

/// CHARACTERIZATION: `decode_bytes` consumes exactly one value, so a valid
/// record followed by any trailing byte is REFUSED, and the encoder is
/// canonical (re-encoding the decoded value reproduces the stored bytes).
#[test]
fn accepted_seed_roundtrip_canonical_and_trailing_bytes_refused() {
    let (expected, bytes) = seed();
    let detail = context("accepted_seed", None, None, &bytes);
    run_case("accepted_seed", detail.clone(), move || {
        let decoded = IndexInfo::decode_bytes(&bytes).expect("valid crate-encoded seed");
        assert_eq!(decoded, expected, "{detail}");
        assert_eq!(
            decoded.encode_bytes().expect("re-encode"),
            expected.encode_bytes().expect("re-encode"),
            "{detail}"
        );
        assert_eq!(
            decoded.encode_bytes().expect("re-encode").as_ref(),
            bytes.as_slice(),
            "encoder not canonical; {detail}"
        );
    });
    let (_, bytes) = seed();
    let mut trailing = bytes.clone();
    trailing.push(0xff);
    let detail = context("trailing_bytes", Some(bytes.len()), Some(0xff), &trailing);
    run_case(
        "trailing_bytes",
        detail.clone(),
        move || match IndexInfo::decode_bytes(&trailing) {
            Ok(_) => panic!("trailing bytes accepted; {detail}"),
            Err(err) => refusal("trailing_bytes", &detail, &trailing, &err),
        },
    );
}

/// Every proper prefix ends mid-value and must be refused; no legacy tier may
/// reinterpret a truncated record.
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
                Ok(_) => panic!("proper prefix accepted; {detail}"),
                Err(err) => refusal("proper_prefix", &detail, &input, &err),
            },
        );
    }
}

/// A single changed byte can still form a different valid record; accepted
/// mutations must round-trip, while structurally invalid ones refuse.
#[test]
fn deterministic_replacements_and_random_mutations() {
    let (_, bytes) = seed();
    for offset in 0..bytes.len() {
        for byte in [0x00, 0xff, 0x7f, 0x80] {
            if bytes[offset] == byte {
                continue;
            }
            let mut input = bytes.clone();
            input[offset] = byte;
            let detail = context("replacement", Some(offset), Some(byte), &input);
            run_case(
                "replacement",
                detail.clone(),
                move || match IndexInfo::decode_bytes(&input) {
                    Ok(value) => {
                        let re_encoded = value.encode_bytes().expect("re-encode accepted mutation");
                        let round_tripped = IndexInfo::decode_bytes(&re_encoded)
                            .expect("re-decode accepted mutation");
                        assert_eq!(
                            value, round_tripped,
                            "accepted mutation not round-trip stable; {detail}"
                        );
                    }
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
        run_case(
            "random_replacement",
            detail.clone(),
            move || match IndexInfo::decode_bytes(&input) {
                Ok(value) => {
                    let re_encoded = value.encode_bytes().expect("re-encode accepted mutation");
                    let round_tripped =
                        IndexInfo::decode_bytes(&re_encoded).expect("re-decode accepted mutation");
                    assert_eq!(
                        value, round_tripped,
                        "accepted mutation not round-trip stable; {detail}"
                    );
                }
                Err(err) => refusal("random_replacement", &detail, &input, &err),
            },
        );
    }
}

/// The declared map count is the first payload byte (postcard writes a varint
/// count before the pairs, `FAMILY_HEADER_BYTES` after the frame). A count the
/// input cannot supply is a refusal, never a value that differs from the seed.
#[test]
fn inflated_map_count_refuses() {
    let (expected, bytes) = seed();
    let original = bytes[FAMILY_HEADER_BYTES];
    assert_eq!(
        original as usize,
        2,
        "producer count byte ({original:#04x}) is not where the encoder puts it; \
         payload {}",
        hex_head(&bytes)
    );
    for count in [u64::MAX, bytes.len() as u64 + 1, u32::MAX as u64] {
        let input = set_declared_count(&bytes, count);
        let detail = context(
            "inflated_map_count",
            Some(FAMILY_HEADER_BYTES),
            None,
            &input,
        );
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

/// A pre-migration `IndexInfo` blob — the payload this key held before the
/// family frame existed — carries no `SDBI` header and must be refused as an
/// unsupported old format instead of being decoded (design §3.1: no in-place
/// upgrade). The payload comes from the real encoder, so the case pins the
/// FRAME dispatch.
#[test]
fn old_bincode_metadata_is_refused() {
    let current_era =
        IndexInfo::from_definitions([IndexDefinition::new(7, vec![IndexInfoItem::new(vec![1])])]);
    let unframed_catalog = postcard::to_allocvec(&current_era).expect("unframed catalog fixture");
    let unframed_list = postcard::to_allocvec(&vec![IndexDefinition::new(
        7,
        vec![IndexInfoItem::new(vec![1])],
    )])
    .expect("unframed definition-list fixture");
    for (label, fixture) in [
        ("unframed catalog", unframed_catalog),
        ("unframed definition list", unframed_list),
    ] {
        let detail = context(label, None, None, &fixture);
        run_case(
            label,
            detail.clone(),
            move || match IndexInfo::decode_bytes(&fixture) {
                Ok(_) => panic!("{label} accepted; {detail}"),
                Err(err) => {
                    refusal(label, &detail, &fixture, &err);
                    let message = err.to_string();
                    assert!(
                        message.contains("unsupported old format"),
                        "{label}: refusal must name the unsupported old format; got {message}"
                    );
                }
            },
        );
    }
}
