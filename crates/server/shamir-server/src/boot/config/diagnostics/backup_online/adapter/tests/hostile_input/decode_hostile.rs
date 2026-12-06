//! Hostile-input tests for the online backup manifest decoder
//! (`manifest::decode`, `crates/server/shamir-sync/src/sync/durability/
//! backup/online/manifest.rs:138`) — the artifact restore and verify read.
//! Every case runs through [`case_runner::run_case`]: no panic, a typed
//! result within the 2 s deadline. The test-only allocator records each
//! case's observed peak live bytes (reported as an aggregate below); the
//! 64x-input + 256 KiB bound in the runner is a test-chosen proportionality
//! bound, NOT a documented decoder cap. Exact case totals are printed at
//! run time and derive from the fixtures (e.g. whatever
//! [`seeds::hostile_field_variants`] returns), not hardcoded numbers.

use super::case_runner;
use super::prng::XorShift64;
use super::seeds;
use crate::sync::durability::backup::online::manifest;

fn decode_or_typed(input: &str) -> Result<(), String> {
    match manifest::decode(input) {
        Ok(_) => Ok(()),
        Err(error) => {
            let message = error.to_string();
            if message.is_empty() {
                Err("empty error message: refusal is not typed".to_owned())
            } else {
                Ok(())
            }
        }
    }
}

fn run_decode_case(label: &str, input: &str) -> usize {
    case_runner::run_case(label, input, |input| decode_or_typed(&input))
}

/// Valid seeds decode `Ok` and round trip canonically:
/// decode(encode(x)) re-encodes byte-for-byte to encode(x).
#[test]
fn valid_seeds_roundtrip() {
    for (name, seed) in seeds::all_seeds() {
        let label = format!("roundtrip:{name}");
        case_runner::run_case(&label, &seed, move |input| {
            let manifest =
                manifest::decode(&input).map_err(|error| format!("valid seed refused: {error}"))?;
            let reencoded = manifest::encode(&manifest)
                .map_err(|error| format!("re-encode refused: {error}"))?;
            if reencoded != input {
                let first = reencoded
                    .bytes()
                    .zip(input.bytes())
                    .position(|(a, b)| a != b)
                    .unwrap_or(0);
                return Err(format!("canonical round trip diverges at offset {first}"));
            }
            Ok(())
        });
    }
}

/// Every proper prefix of every seed: truncation never panics, hangs or
/// over-allocates; it refuses typed.
#[test]
fn proper_prefix_truncations() {
    let mut cases = 0usize;
    let mut max_peak = 0usize;
    for (name, seed) in seeds::all_seeds() {
        for cut in 0..seed.len() {
            let input = seed[..cut].to_owned();
            let label = format!("prefix:{name}:{cut}");
            max_peak = max_peak.max(run_decode_case(&label, &input));
            cases += 1;
        }
    }
    println!("proper_prefix_truncations: {cases} cases; max observed peak live bytes {max_peak}");
}

/// Single-byte replacement by 00, ff, 7f and 80. Every byte offset for
/// seeds <= 512 bytes; above 512 a stride of 7 keeps the family bounded
/// without losing coverage of any region.
#[test]
fn single_byte_replacements() {
    const REPLACEMENTS: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];
    const FULL_COVERAGE_LIMIT: usize = 512;
    const STRIDE: usize = 7;
    let mut cases = 0usize;
    let mut max_peak = 0usize;
    for (name, seed) in seeds::all_seeds() {
        let stride = if seed.len() <= FULL_COVERAGE_LIMIT {
            1
        } else {
            STRIDE
        };
        for offset in (0..seed.len()).step_by(stride) {
            for byte in REPLACEMENTS {
                let mut bytes = seed.clone().into_bytes();
                bytes[offset] = byte;
                let input = String::from_utf8_lossy(&bytes).into_owned();
                let label = format!("byte:{name}:{offset}:{byte:02x}");
                max_peak = max_peak.max(run_decode_case(&label, &input));
                cases += 1;
            }
        }
    }
    println!("single_byte_replacements: {cases} cases; max observed peak live bytes {max_peak}");
}

/// Every field of the manifest replaced by hostile values: huge counts,
/// negative-looking numbers, empty and very long strings, path-like names,
/// duplicates, mismatching checksums, unknown extra fields, wrong versions.
/// The family size is exactly what [`seeds::hostile_field_variants`]
/// returns (counted from its pushes); no hardcoded total is claimed here.
#[test]
fn hostile_field_values() {
    let mut cases = 0usize;
    let mut max_peak = 0usize;
    let mut variants_per_seed = 0usize;
    for (name, seed) in [
        ("seed_minimal", seeds::seed_minimal()),
        ("seed_rich", seeds::seed_rich()),
    ] {
        let variants = seeds::hostile_field_variants(&seed);
        variants_per_seed = variants.len();
        for (label, input) in variants {
            let full = format!("{name}:{label}");
            max_peak = max_peak.max(run_decode_case(&full, &input));
            cases += 1;
        }
    }
    println!(
        "hostile_field_values: {cases} cases ({variants_per_seed} hostile_field_variants \
         per seed); max observed peak live bytes {max_peak}"
    );
}

fn nested_deep(depth: usize) -> serde_json::Value {
    let mut deep = serde_json::Value::String("leaf".to_owned());
    for _ in 0..depth {
        deep = serde_json::Value::Array(vec![deep]);
    }
    deep
}

/// Format-aware structural hostility: deep nesting (serde_json's recursion
/// limit must refuse typed), inflated member counts bounded by the input
/// itself, and hostile JSON shape (trailing tokens, NUL, raw control
/// bytes, non-object documents).
#[test]
fn deep_nesting_and_counts() {
    let minimal = seeds::seed_minimal();
    let mut cases = 0usize;
    let mut max_peak = 0usize;

    for depth in [500usize, 4096] {
        let mut value: serde_json::Value = serde_json::from_str(&minimal).expect("seed parses");
        value["zzz_deep"] = nested_deep(depth);
        let input = serde_json::to_string(&value).expect("deep text");
        let label = format!("nesting:{depth}-deep-extra");
        max_peak = max_peak.max(run_decode_case(&label, &input));
        cases += 1;
    }

    let mut value: serde_json::Value = serde_json::from_str(&minimal).expect("seed parses");
    let mut repos = serde_json::Map::new();
    for index in 0..2048u32 {
        repos.insert(
            format!("repo{index}"),
            serde_json::json!({"wal_position": 0, "store_dir": "s", "schema_version": 0}),
        );
    }
    value["consistency"]["per_repo"] = serde_json::Value::Object(repos);
    let input = serde_json::to_string(&value).expect("repos text");
    max_peak = max_peak.max(run_decode_case("counts:2048-repos", &input));
    cases += 1;

    let input = minimal.clone() + "]";
    max_peak = max_peak.max(run_decode_case("shape:trailing-bracket", &input));
    cases += 1;

    let input = minimal.clone() + "trailing";
    max_peak = max_peak.max(run_decode_case("shape:trailing-text", &input));
    cases += 1;

    max_peak = max_peak.max(run_decode_case("shape:nul-in-string", "{\"a\": \"\u{0}\"}"));
    cases += 1;

    max_peak = max_peak.max(run_decode_case(
        "shape:control-in-string",
        "{\"a\": \"\u{7}\"}",
    ));
    cases += 1;

    max_peak = max_peak.max(run_decode_case("shape:array-document", "[1,2,3]"));
    max_peak = max_peak.max(run_decode_case("shape:number-document", "42"));
    max_peak = max_peak.max(run_decode_case("shape:string-document", "\"v2\""));
    cases += 3;

    println!("deep_nesting_and_counts: {cases} cases; max observed peak live bytes {max_peak}");
}

/// 256 deterministic pseudo-random byte strings from a fixed-seed xorshift,
/// each 1..=1024 bytes, UTF-8-lossy re-encoded like the reader's str
/// boundary would see them.
#[test]
fn pseudo_random_inputs() {
    const N: usize = 256;
    const FIXED_SEED: u64 = 0x5eed_268f_2132_0001;
    let mut rng = XorShift64::new(FIXED_SEED);
    let mut cases = 0usize;
    let mut max_peak = 0usize;
    for index in 0..N {
        let len = 1 + (rng.next_u64() as usize) % 1024;
        let bytes = rng.bytes(len);
        let lossy = String::from_utf8_lossy(&bytes).into_owned();
        let label = format!("random:{index}:{len}");
        max_peak = max_peak.max(run_decode_case(&label, &lossy));
        cases += 1;
    }
    println!("pseudo_random_inputs: {cases} cases; max observed peak live bytes {max_peak}");
}
