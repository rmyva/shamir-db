//! Hostile-input properties for the logical dump reader: the artifact
//! decoder, the verifier and the logical-import preflight. Deterministic
//! only; every case is panic-guarded, time-checked and allocation-bounded.

use std::fs;
use std::time::Duration;

use shamir_sync::replication_seed::{
    decode_canonical, encode_canonical, verify_dump_with_diagnostics, DumpReport, PortableItem,
    SectionKind, SectionRecord,
};
use tokio::runtime::{Builder, Runtime};
use tokio_util::sync::CancellationToken;

use super::hostile_alloc::{assert_clean, guarded, run_case, run_value_case};
use super::hostile_seed::{
    declared_record_count, deeply_nested, duplicate_keys, lying_trailer, out_of_order_keys,
    prefixes, read_items, replacements, schema_only_with_records, seed_full, seed_schema_like,
    splice_u32, write_artifact, Xorshift64,
};
use crate::logical_import::{import, LogicalImportArgs, LogicalImportError};

/// Mutation stride above the small-seed limit keeps the binary near five
/// seconds in debug builds; small seeds use stride 1 (every offset).
const REPLACEMENT_STRIDE: usize = 8;
/// Seeds up to this length are mutated at every offset.
const SMALL_SEED_MAX_BYTES: usize = 512;
/// Observed decoder cap `FRAME_LIMIT` (shamir-sync codec.rs).
const FRAME_LIMIT: u32 = 16 * 1024 * 1024;
const REPLACEMENT_BYTES: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];
/// Fixed xorshift seed for pseudo-random hostile byte strings.
const RANDOM_SEED: u64 = 0x1234_5678_9abc_def0;
const RANDOM_CASES: usize = 64;
/// Observed canonical MessagePack depth cap (canonical_lengths.rs
/// `MAX_DEPTH`); one generic array per level.
const DEPTH_CAP: usize = 64;
/// Logical lists at this depth (2 containers per level plus the terminal
/// scalar at depth 2*31 < 64) must still decode.
const LIST_DEPTH_OK: usize = 31;
/// First logical-list depth whose terminal scalar reaches container depth
/// 64 and must be refused.
const LIST_DEPTH_OVER: usize = 32;

/// Judge factory: expect the input to be accepted (`true`) or refused.
fn judge(
    expect_accepted: bool,
) -> impl Fn(&Result<bool, String>, Duration, u64) -> Vec<String> + Send {
    move |outcome: &Result<bool, String>, elapsed, peak| {
        let mut problems = Vec::new();
        match outcome {
            Err(problem) => problems.push(problem.clone()),
            Ok(decoded) if *decoded != expect_accepted => {
                if expect_accepted {
                    problems.push("boundary input was refused".to_string());
                } else {
                    problems.push("hostile input decoded as valid".to_string());
                }
            }
            Ok(_) => {}
        }
        if elapsed > super::hostile_alloc::CASE_BUDGET {
            problems.push(format!(
                "elapsed {elapsed:?} exceeds {:?}",
                super::hostile_alloc::CASE_BUDGET
            ));
        }
        if peak > super::hostile_alloc::ALLOC_BOUND_BYTES {
            problems.push(format!(
                "peak {peak} bytes exceeds {}",
                super::hostile_alloc::ALLOC_BOUND_BYTES
            ));
        }
        problems
    }
}

fn runtime() -> Runtime {
    Builder::new_current_thread().enable_all().build().unwrap()
}

fn frame_payloads(bytes: &[u8]) -> Vec<Vec<u8>> {
    let header_length = u32::from_be_bytes(bytes[12..16].try_into().expect("header length"));
    let mut offset = 16 + header_length as usize + 32;
    let mut payloads = Vec::new();
    while offset + 4 <= bytes.len() {
        let frame_length = u32::from_be_bytes(bytes[offset..offset + 4].try_into().unwrap());
        let payload_end = offset + 4 + frame_length as usize;
        if payload_end + 32 > bytes.len() {
            break;
        }
        payloads.push(bytes[offset + 4..payload_end].to_vec());
        offset = payload_end + 32;
    }
    payloads
}

fn refused_import(
    case: &str,
    artifact: Vec<u8>,
    schema_only: bool,
    expected: &'static str,
) -> Option<()> {
    let diagnostic = artifact.clone();
    guarded(
        case,
        0,
        *diagnostic.last().unwrap_or(&0),
        &diagnostic,
        move || {
            // The allocation budget covers this whole worker: tempdir setup,
            // import and cleanup, not only the parser call.
            let dir = tempfile::tempdir().unwrap();
            let input = dir.path().join("input.mpack");
            let target = dir.path().join("target");
            fs::write(&input, &artifact).unwrap();
            match runtime().block_on(import(
                LogicalImportArgs {
                    input,
                    target: target.clone(),
                    schema_only,
                    as_db: None,
                },
                CancellationToken::new(),
            )) {
                Err(error) => {
                    let cleaned = !target.exists()
                        && fs::read_dir(target.parent().unwrap()).is_ok_and(|mut entries| {
                            entries.all(|entry| {
                                let name = entry.unwrap().file_name().to_string_lossy().to_string();
                                !name.starts_with(".logical-import-")
                                    && !name.ends_with(".import.lock")
                            })
                        });
                    if cleaned {
                        Ok(variant_tag(&error))
                    } else {
                        Err(format!("refusal left target or staging artefact: {error}"))
                    }
                }
                Ok(report) => Err(format!("import published: {report:?}")),
            }
        },
        move |outcome: &Result<Result<String, String>, String>, elapsed, peak| {
            let mut problems = Vec::new();
            match outcome {
                Err(problem) => problems.push(problem.clone()),
                Ok(inner) => match inner {
                    Err(problem) => problems.push(problem.clone()),
                    Ok(tag) if tag != expected => {
                        problems.push(format!("expected {expected} refusal, got {tag}"))
                    }
                    Ok(_) => {}
                },
            }
            if elapsed > super::hostile_alloc::CASE_BUDGET {
                problems.push(format!(
                    "elapsed {elapsed:?} exceeds {:?}",
                    super::hostile_alloc::CASE_BUDGET
                ));
            }
            if peak > super::hostile_alloc::ALLOC_BOUND_BYTES {
                problems.push(format!(
                    "peak {peak} bytes exceeds {}",
                    super::hostile_alloc::ALLOC_BOUND_BYTES
                ));
            }
            problems
        },
    )
    .map(|_| ())
}

fn variant_tag(error: &LogicalImportError) -> String {
    match error {
        LogicalImportError::Artifact(_) => "Artifact".to_string(),
        LogicalImportError::DuplicateRecordKey { .. } => "DuplicateRecordKey".to_string(),
        LogicalImportError::OutOfOrderRecordKey { .. } => "OutOfOrderRecordKey".to_string(),
        LogicalImportError::Preflight(_) => "Preflight".to_string(),
        other => format!("unexpected {other:?}"),
    }
}

#[test]
fn truncations_and_single_byte_replacements_stay_typed_and_bounded() {
    for seed in [seed_full(), seed_schema_like()] {
        for (end, truncated) in prefixes(seed).into_iter().enumerate() {
            run_case("prefix", end, 0, truncated);
        }
        let stride = if seed.len() <= SMALL_SEED_MAX_BYTES {
            1
        } else {
            REPLACEMENT_STRIDE
        };
        for byte in REPLACEMENT_BYTES {
            for (offset, mutated) in replacements(seed, stride, byte) {
                run_case("replace", offset, byte, mutated);
            }
        }
    }
    assert_clean("truncations_and_replacements");
}

#[test]
fn inflated_declared_fields_refuse_within_allocation_bounds() {
    let seed = seed_full();
    let header_length = u32::from_be_bytes(seed[12..16].try_into().unwrap());
    let first_frame = 16 + header_length as usize + 32;
    for value in [0, 1, FRAME_LIMIT, FRAME_LIMIT + 1, u32::MAX] {
        run_case("header_length", 12, 0, splice_u32(seed, 12, value));
    }
    for value in [0, u32::MAX, 2 << 16] {
        run_case("version_flags", 8, 0, splice_u32(seed, 8, value));
    }
    for value in [0, FRAME_LIMIT, FRAME_LIMIT + 1, u32::MAX] {
        run_case(
            "frame_length",
            first_frame,
            0,
            splice_u32(seed, first_frame, value),
        );
    }
    let depths = [DEPTH_CAP - 1, DEPTH_CAP, DEPTH_CAP + 1, 400];
    for depth in depths {
        run_case("nested", first_frame, depth as u8, deeply_nested(depth));
    }
    for depth in [DEPTH_CAP - 1, DEPTH_CAP, DEPTH_CAP + 1] {
        let input = super::hostile_seed::nested_value_bytes(depth);
        let diagnostic = input.clone();
        let expect_accepted = depth < DEPTH_CAP;
        guarded(
            "generic_value_depth",
            depth,
            0,
            &diagnostic,
            move || decode_canonical::<serde_json::Value>(input.as_slice()).is_ok(),
            judge(expect_accepted),
        );
    }
    let lists = super::hostile_seed::nested_logical_value_bytes(LIST_DEPTH_OK);
    assert!(
        shamir_sync::replication_seed::decode_value(&lists).is_ok(),
        "{LIST_DEPTH_OK} nested logical lists must decode"
    );
    for depth in [LIST_DEPTH_OVER, 100] {
        run_value_case(
            "nested_logical_value",
            depth,
            super::hostile_seed::nested_logical_value_bytes(depth),
        );
    }
    run_case("lying_trailer", 0, 0, lying_trailer());
    run_case("declared_count_zero", 0, 0, declared_record_count(0));
    run_case(
        "declared_count_u32_max",
        0,
        0,
        declared_record_count(u32::MAX as u64),
    );
    run_case(
        "declared_count_u64_max",
        0,
        0,
        declared_record_count(u64::MAX),
    );
    run_case("schema_only_records", 0, 0, schema_only_with_records());
    assert_clean("inflated_fields");
}

#[test]
fn xorshift_random_inputs_stay_typed_and_bounded() {
    let seed = seed_full();
    let mut rng = Xorshift64::new(RANDOM_SEED);
    for index in 0..RANDOM_CASES {
        let length = 1 + (rng.next_u64() as usize) % 8192;
        run_case("random", index, 0, rng.blob(length));
    }
    for index in 0..RANDOM_CASES {
        let offset = (rng.next_u64() as usize) % seed.len();
        let mut byte = rng.byte();
        while byte == seed[offset] {
            byte = rng.byte();
        }
        run_case(
            &format!("random_flip_{index}"),
            offset,
            byte,
            super::hostile_seed::replace_byte(seed, offset, byte),
        );
    }
    assert_clean("xorshift_random");
}

#[test]
fn canonical_round_trip_on_valid_seeds() {
    for seed in [seed_full(), seed_schema_like()] {
        let report: DumpReport = verify_dump_with_diagnostics(std::io::Cursor::new(seed))
            .unwrap_or_else(|error| panic!("valid seed refused: {error}"));
        assert_eq!(report.bytes, seed.len() as u64);
        let (header, items) = read_items(seed);
        assert_eq!(report.header, header);
        // The writer needs every section of the inventory, empty ones included.
        let mut sections: Vec<(SectionKind, Vec<PortableItem>)> = header
            .sections
            .iter()
            .map(|inventory| (inventory.section, Vec::new()))
            .collect();
        for item in items {
            let section = section_of_item(&item);
            sections
                .iter_mut()
                .find(|(kind, _)| *kind == section)
                .expect("item section is in the header inventory")
                .1
                .push(item);
        }
        let rewritten = write_artifact(header, &sections);
        assert_eq!(rewritten.as_slice(), seed, "decode(encode(x)) must equal x");
        // The last frame is the trailer, a different record type.
        let payloads = frame_payloads(seed);
        let (_trailer, section_frames) = payloads.split_last().expect("trailer frame");
        for payload in section_frames {
            let record: SectionRecord<PortableItem> =
                decode_canonical(payload).expect("seed frame decodes");
            let encoded = encode_canonical(&record).expect("canonical frame re-encodes");
            assert_eq!(&encoded, payload, "frame encoding is not canonical");
        }
    }
    assert_clean("canonical_round_trip");
}

fn section_of_item(item: &PortableItem) -> SectionKind {
    match item {
        PortableItem::Identity(_) => SectionKind::Identities,
        PortableItem::Database(_) => SectionKind::Database,
        PortableItem::Repository(_) => SectionKind::Repositories,
        PortableItem::Table(_) => SectionKind::Tables,
        PortableItem::PortableSchema(_) => SectionKind::PortableSchemas,
        PortableItem::Validator(_) | PortableItem::Function(_) => {
            SectionKind::ValidatorsAndFunctions
        }
        PortableItem::GuestWasmModule(_) => SectionKind::GuestWasmModules,
        PortableItem::Binding(_) => SectionKind::Bindings,
        PortableItem::IndexDescriptor(_) => SectionKind::IndexDescriptors,
        PortableItem::Acl(_) => SectionKind::Acls,
        PortableItem::Record(_) => SectionKind::Records,
    }
}

#[test]
fn refused_imports_never_publish_a_target_or_stage() {
    let seed = seed_full();
    let wrong_version = super::hostile_seed::replace_byte(seed, 9, 2);
    let mut corrupt_checksum = seed.clone();
    let last = corrupt_checksum.len() - 1;
    corrupt_checksum[last] ^= 1;
    let cases: [(&str, Vec<u8>, bool, &str); 7] = [
        ("wrong_version", wrong_version, false, "Artifact"),
        ("corrupt_checksum", corrupt_checksum, false, "Artifact"),
        (
            "inflated_header_length",
            splice_u32(seed, 12, u32::MAX),
            false,
            "Artifact",
        ),
        (
            "duplicate_keys",
            duplicate_keys(),
            false,
            "DuplicateRecordKey",
        ),
        (
            "out_of_order_keys",
            out_of_order_keys(),
            false,
            "OutOfOrderRecordKey",
        ),
        (
            // The stream verifier refuses a record item under a schema-only
            // scope (`stream/state.rs`) while the artifact is verified, which
            // runs before `check_header`, so the typed refusal is `Artifact`.
            "schema_only_with_records",
            schema_only_with_records(),
            false,
            "Artifact",
        ),
        (
            "schema_only_mismatch",
            seed_schema_like().clone(),
            true,
            "Preflight",
        ),
    ];
    let mut count = 0usize;
    for (name, artifact, schema_only, expected) in cases {
        let outcome = refused_import(name, artifact, schema_only, expected);
        assert!(
            outcome.is_some(),
            "case {name} failed its instrumented guard"
        );
        count += 1;
    }
    assert_eq!(count, 7, "typed refusal case count");
}
