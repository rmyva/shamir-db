//! Hostile reopen tests for the logical-import retry receipt decoder
//! `Receipt::read` (inventory row I:204, task #2191 lane 5).
//!
//! Consumer: `crates/server/shamir-server/src/boot/config/diagnostics/
//! logical/logical_import/stage/receipt.rs:52` `Receipt::read` (pub(crate),
//! called directly). Producer: the same file's `Receipt::write`
//! (`receipt.rs:36`, `serde_json::to_string_pretty`) — the real writer;
//! every seed byte comes from the stored bytes it produces. Oracle: a
//! damaged receipt must end in the typed `LogicalImportError::Receipt`
//! refusal (or `Ok(None)` for a missing file); it must not delete or alter
//! anything, and the uncorrupted sibling files in the staged directory
//! must be untouched. A file-read limit (unbounded `read_to_string`,
//! receipt.rs:54) is distinguished from the decoder refusal in the report:
//! the file read happens BEFORE the decoder and has no byte cap (SUSPECTED
//! DEFECT, reported, allocation noted below).

use std::fs;
use std::path::Path;

use tempfile::TempDir;

use crate::boot::config::diagnostics::logical::logical_import::stage::receipt::{
    Receipt, RECEIPT_NAME,
};
use crate::boot::config::diagnostics::logical::logical_import::LogicalImportError;
use crate::tests::boot::config::hostile_input::alloc::armed_bytes;
use crate::tests::boot::config::hostile_input::prng::{hex_head, Xorshift};
use crate::tests::boot::config::hostile_input::watchdog::run_case;

/// Allocation bound derived from the code: `serde_json` reserves at most
/// `MAX_PREALLOC_BYTES` (1 MiB, serde's `size_hint::cautious`) before
/// reading, and `read_to_string` allocates the file size once
/// (receipt.rs:54); the seed file is far below 4 KiB.
const READ_ALLOC_BOUND: u64 = (1 << 20) + 8192;

fn fail(case: &str, input: &[u8], why: &str) -> ! {
    panic!(
        "case '{case}': {why}; len={}; hex(head)={}",
        input.len(),
        hex_head(input)
    )
}

fn seed_receipt() -> Receipt {
    Receipt {
        artifact_sha256: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".into(),
        source_db: "db1".into(),
        imported_db: "db2".into(),
        schema_only: false,
        format_epoch: 1,
        generator: "logical-import-test".into(),
    }
}

fn stored_bytes() -> Vec<u8> {
    let dir = staged_dir();
    seed_receipt()
        .write(dir.path())
        .expect("producer Receipt::write");
    let bytes = fs::read(dir.path().join(RECEIPT_NAME)).expect("read stored bytes");
    drop(dir);
    bytes
}

fn staged_dir() -> TempDir {
    tempfile::tempdir().expect("tempdir")
}

fn receipt_error(error: LogicalImportError) -> Result<(), String> {
    match error {
        LogicalImportError::Receipt(_) => Ok(()),
        other => Err(format!("wrong error variant {other}")),
    }
}

fn read_from(dir: &Path) -> Result<Option<Receipt>, LogicalImportError> {
    Receipt::read(dir)
}

/// Accepted-mutation stability: producer re-encode (Receipt::write,
/// receipt.rs:36) -> read gives the same value.
fn assert_write_read_stable(case: &str, decoded: &Receipt) {
    let dir = staged_dir();
    decoded
        .write(dir.path())
        .unwrap_or_else(|error| panic!("{case}: producer re-encode failed: {error}"));
    let again = read_from(dir.path())
        .unwrap_or_else(|error| panic!("{case}: re-read failed: {error}"))
        .unwrap_or_else(|| panic!("{case}: re-written receipt vanished"));
    assert_eq!(
        again, *decoded,
        "{case}: decode -> producer re-encode -> read is not stable"
    );
}

/// Producer-derived corrupt bytes: one replaced byte in the writer's own
/// output (no hand-authored fixture JSON).
fn corrupt_producer_bytes(stored: &[u8]) -> Vec<u8> {
    let mut input = stored.to_vec();
    input[0] = b'#'; // first byte of the writer output is '{'
    input
}

/// Control: the writer's bytes decode to the seed value; a directory with
/// no receipt is `Ok(None)` (never imported).
#[test]
fn control_valid_receipt_reads_back() {
    let stored = stored_bytes();
    let dir = staged_dir();
    fs::write(dir.path().join(RECEIPT_NAME), &stored).expect("write stored bytes");
    let root = dir.path().to_path_buf();
    let subject_root = root.clone();
    let diag = stored.clone();
    let decoded = run_case("control", &diag, move || read_from(&subject_root));
    let decoded = decoded
        .unwrap_or_else(|error| panic!("accepted seed must decode: {error}"))
        .expect("receipt must exist");
    assert_eq!(decoded, seed_receipt(), "decoded value must equal the seed");
    // Same instance: refusal and control on the same directory; the corrupt
    // bytes are one replaced byte of the producer output.
    let damaged = corrupt_producer_bytes(&stored);
    let diag_head = [damaged[0]];
    fs::write(dir.path().join(RECEIPT_NAME), &damaged).expect("corrupt");
    let diag = diag_head;
    let subject_root = root.clone();
    let result = run_case("same-dir_refusal", &diag, move || read_from(&subject_root));
    match result {
        Err(error) => {
            if let Err(why) = receipt_error(error) {
                fail("same-dir refusal", &diag, &why);
            }
        }
        Ok(_) => fail("same-dir refusal", &diag, "corrupt receipt accepted"),
    }
    // Missing file: Ok(None), typed separately from a refusal.
    fs::remove_file(dir.path().join(RECEIPT_NAME)).expect("remove");
    let root = dir.path().to_path_buf();
    let missing = run_case("missing", b"", move || read_from(&root));
    assert!(
        missing.expect("missing must be Ok(None)").is_none(),
        "missing receipt must decode to None"
    );
}

/// Empty input and every proper prefix: typed refusal; nothing on disk is
/// modified by the refusal.
#[test]
fn empty_and_prefixes_refuse_without_side_effects() {
    let stored = stored_bytes();
    let marker_path = "sibling.txt";
    for cut in 0..stored.len() {
        let snapshot = stored[..cut].to_vec();
        let case = format!("prefix@{cut}");
        let dir = staged_dir();
        fs::write(dir.path().join(marker_path), b"keep").expect("sibling");
        fs::write(dir.path().join(RECEIPT_NAME), &snapshot).expect("write prefix");
        let root = dir.path().to_path_buf();
        let case_arg = case.clone();
        let diag = snapshot.clone();
        let subject_root = root.clone();
        let result = run_case(&case_arg, &diag, move || read_from(&subject_root));
        match result {
            Err(error) => {
                if let Err(why) = receipt_error(error) {
                    fail(&case, &snapshot, &why);
                }
            }
            Ok(_) => fail(
                &case,
                &snapshot,
                &format!("truncated receipt of len {} accepted", snapshot.len()),
            ),
        }
        assert_eq!(
            fs::read(dir.path().join(marker_path)).expect("sibling intact"),
            b"keep",
            "sibling file must be untouched by refusals"
        );
    }
}

/// Single-byte replacements by 00/ff/7f/80 at every offset (seed is well
/// under 512 bytes, stride 1): typed refusal or a DIFFERENT decoded value
/// (serde_json has no checksum; a replaced value byte that still parses is
/// a different receipt, not the seed one).
#[test]
fn single_byte_replacements_refuse_or_differ() {
    let stored = stored_bytes();
    for offset in 0..stored.len() {
        for &byte in &[0x00u8, 0xff, 0x7f, 0x80] {
            let mut input = stored.clone();
            if input[offset] == byte {
                continue; // mutation changed nothing: skip no-op flips
            }
            input[offset] = byte;
            let case = format!("repl@{offset}:{byte:02x}");
            let snapshot = input.clone();
            let dir = staged_dir();
            fs::write(dir.path().join(RECEIPT_NAME), &snapshot).expect("write");
            let root = dir.path().to_path_buf();
            let case_arg = case.clone();
            let diag = snapshot.clone();
            let subject_root = root.clone();
            let result = run_case(&case_arg, &diag, move || read_from(&subject_root));
            match result {
                Err(error) => {
                    if let Err(why) = receipt_error(error) {
                        fail(&case, &snapshot, &why);
                    }
                }
                Ok(Some(decoded)) => {
                    assert_ne!(
                        decoded,
                        seed_receipt(),
                        "replaced byte at {offset} decoded to the seed: byte ignored"
                    );
                    assert_write_read_stable("single_byte_replacement", &decoded);
                }
                Ok(None) => fail(
                    "single_byte_replacement",
                    &snapshot,
                    "written receipt vanished",
                ),
            }
        }
    }
}

/// Trailing bytes: `serde_json::from_str` documents that trailing
/// characters after the value are an error, so one trailing byte must be a
/// typed refusal (green; kept here because the receipt gates idempotent
/// retry acceptance).
#[test]
fn trailing_bytes_refuse() {
    let stored = stored_bytes();
    let mut input = stored.clone();
    input.push(0x7d); // trailing closing brace byte
    let snapshot = input;
    let diag = snapshot.clone();
    let dir = staged_dir();
    fs::write(dir.path().join(RECEIPT_NAME), &snapshot).expect("write");
    let root = dir.path().to_path_buf();
    let subject_root = root.clone();
    let result = run_case("trailing", &diag, move || read_from(&subject_root));
    match result {
        Err(error) => {
            if let Err(why) = receipt_error(error) {
                fail("trailing", &snapshot, &why);
            }
        }
        Ok(_) => fail("trailing", &snapshot, "trailing byte accepted"),
    }
}

/// Oversize receipt written by the PRODUCER (Receipt::write with a 64 KiB
/// digest field). The decoder has no byte cap (receipt.rs:54-59 reads the
/// whole file before decoding): the documented outcome is an accepted Ok
/// whose value equals the written receipt and is stable under producer
/// re-encode. The missing file-read limit is the SUSPECTED DEFECT reported
/// (allocation proportional to file size before decode); it is NOT kept
/// as a refusal red oracle, because acceptance is the documented behavior.
#[test]
fn oversize_producer_receipt_is_accepted_and_stable() {
    let mut big_receipt = seed_receipt();
    big_receipt.artifact_sha256 = "a".repeat(65 * 1024);
    let dir = staged_dir();
    big_receipt
        .write(dir.path())
        .expect("producer Receipt::write");
    let stored = fs::read(dir.path().join(RECEIPT_NAME)).expect("read producer bytes");
    assert!(
        stored.len() > 64 * 1024,
        "producer receipt must exceed a 64 KiB read budget"
    );
    let root = dir.path().to_path_buf();
    let subject_root = root.clone();
    let decoded = run_case("oversize_producer", b"producer 65KiB receipt", move || {
        read_from(&subject_root)
    })
    .unwrap_or_else(|error| panic!("producer receipt must decode: {error}"))
    .expect("oversize receipt must exist");
    assert_eq!(
        decoded, big_receipt,
        "accepted oversize receipt must equal the written value"
    );
    assert_write_read_stable("oversize_producer", &decoded);
    // Damaged oversize bytes (one replaced producer byte): refusal or a
    // differing value, never the written value back.
    let mut damaged = stored.clone();
    damaged[20] = damaged[20].wrapping_add(1);
    fs::write(dir.path().join(RECEIPT_NAME), &damaged).expect("write damaged");
    let diag = stored[..8].to_vec();
    let root = dir.path().to_path_buf();
    let subject_root = root.clone();
    let result = run_case("oversize_damaged", &diag, move || read_from(&subject_root));
    match result {
        Err(error) => {
            if let Err(why) = receipt_error(error) {
                fail("oversize_damaged", &diag, &why);
            }
        }
        Ok(Some(decoded)) => {
            assert_ne!(
                decoded, big_receipt,
                "damaged oversize byte decoded to the written value: byte ignored"
            );
            assert_write_read_stable("oversize_damaged", &decoded);
        }
        Ok(None) => fail("oversize_damaged", &diag, "receipt vanished"),
    }
}

/// Nesting depth 10,000 built by real repetition (one open bracket repeated
/// N times and one leaf) inside an UNKNOWN field of the producer document.
/// VERIFIED against the pinned serde_json 1.0.149 source
/// (`Deserializer::ignore_value`, de.rs:1102): unknown-field values are
/// skipped ITERATIVELY with an explicit scratch stack, and
/// `check_recursion!` (de.rs:1374-1382) guards only the typed recursive
/// descent, NOT `ignore_value` — so a 10k-deep unknown field does NOT hit
/// the recursion limit and is silently skipped. The documented actual
/// outcome is an accepted read whose KNOWN fields still decode to the seed
/// receipt; the earlier recursion-refusal claim was wrong and is removed.
#[test]
fn nesting_depth_10k_unknown_field_is_iteratively_skipped() {
    // Derived from producer output and STRUCTURALLY LOCATED CORRECTLY: the
    // producer's trailing object close is stripped, an UNKNOWN field
    // ("ignored_field") is inserted before it, and its value is real 10k
    // nesting (one marker byte per level and one leaf, lesson 10). serde
    // walks unknown fields as IgnoredAny, so the deep skip happens inside
    // a well-formed producer-framed document.
    let stored = stored_bytes();
    let close = stored
        .iter()
        .rposition(|byte| *byte == b'}')
        .expect("producer JSON must end with an object close");
    let mut input = Vec::new();
    input.extend_from_slice(&stored[..close]); // producer body minus final '}'
    input.extend_from_slice(b",\"ignored_field\":[");
    // Real nesting: one marker byte per level.
    input.extend(std::iter::repeat_n(b'[', 10_000));
    input.push(b'0'); // leaf
    input.extend(std::iter::repeat_n(b']', 10_000));
    input.push(b']');
    input.push(b'}'); // restore the producer's object close
                      // Structural-location control: the hostile input still contains the
                      // full producer bytes except the single close brace that was moved.
    assert!(
        input.starts_with(&stored[..close]) && input.ends_with(&stored[close..]),
        "fixture must preserve the producer frame"
    );
    let snapshot = input;
    let diag = snapshot.clone();
    let dir = staged_dir();
    fs::write(dir.path().join(RECEIPT_NAME), &snapshot).expect("write");
    let root = dir.path().to_path_buf();
    let subject_root = root.clone();
    let decoded = run_case("nest_10k", &diag, move || read_from(&subject_root))
        .unwrap_or_else(|error| panic!("nest_10k: deep unknown field must be skipped, got {error}"))
        .unwrap_or_else(|| panic!("nest_10k: written receipt vanished"));
    assert_eq!(
        decoded,
        seed_receipt(),
        "nest_10k: the known fields must decode to the seed receipt"
    );
}

/// 64 pseudo-random byte strings from the fixed-seed xorshift: typed
/// refusal or a differing decoded value.
#[test]
fn pseudo_random_inputs_refuse_or_differ() {
    let mut rng = Xorshift::new(0x5EED_0204);
    for n in 0..64u32 {
        let len = (rng.next_u64() as usize % 96) + 1;
        let input = rng.pseudo_bytes(len);
        let case = format!("rand#{n}");
        let snapshot = input.clone();
        let dir = staged_dir();
        fs::write(dir.path().join(RECEIPT_NAME), &snapshot).expect("write");
        let root = dir.path().to_path_buf();
        let case_arg = case.clone();
        let diag = snapshot.clone();
        let subject_root = root.clone();
        let decoded = run_case(&case_arg, &diag, move || read_from(&subject_root));
        match decoded {
            Err(error) => {
                if let Err(why) = receipt_error(error) {
                    fail(&case, &snapshot, &why);
                }
            }
            Ok(Some(decoded)) => {
                assert_ne!(decoded, seed_receipt(), "random input decoded to the seed");
                assert_write_read_stable("pseudo_random", &decoded);
            }
            Ok(None) => fail("pseudo_random", &snapshot, "written receipt vanished"),
        }
    }
}

/// Allocation bound: armed requested bytes for one corrupted-file read
/// must stay under the derived bound (serde's 1 MiB cautious reservation
/// plus one file-size read; seed far below 4 KiB).
#[test]
fn allocation_bound() {
    let stored = stored_bytes();
    let hostile = corrupt_producer_bytes(&stored);
    let diag = hostile.clone();
    let dir = staged_dir();
    fs::write(dir.path().join(RECEIPT_NAME), &hostile).expect("write producer-derived input");
    let root = dir.path().to_path_buf();
    let (_, used) = run_case("alloc", &diag, move || {
        let refusal = || match read_from(&root) {
            Err(error) => {
                if let Err(why) = receipt_error(error) {
                    fail("alloc_refusal_stage", &hostile, &why);
                }
            }
            Ok(_) => fail("alloc_refusal_stage", &hostile, "corrupt receipt accepted"),
        };
        refusal();
        armed_bytes(refusal)
    });
    assert!(
        used <= READ_ALLOC_BOUND,
        "refusal read allocated {used} bytes, derived bound is {READ_ALLOC_BOUND}"
    );
}
