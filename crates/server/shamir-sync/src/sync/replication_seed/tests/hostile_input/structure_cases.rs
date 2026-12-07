use serde_bytes::Bytes;

use crate::replication_seed::codec::{decode, encode, referenced};
use crate::replication_seed::tests::hostile_input::watchdog::{guarded, hex_prefix};
use crate::replication_seed::validate_lengths::validate_lengths;
use crate::replication_seed::SeedError;
use shamir_collections::TMap;
use shamir_types::core::interner::InternerKey;
use shamir_types::types::value::InnerValue;

fn refuse(error: SeedError, case: &str, input: &[u8]) {
    assert!(
        matches!(error, SeedError::Invalid(_)),
        "{case}; input={}",
        hex_prefix(input)
    );
}

/// Length in bytes of a MessagePack container header at the start of `bytes`,
/// parsed from the producer output's own marker byte.
fn container_header_len(bytes: &[u8], label: &str) -> usize {
    match bytes[0] {
        0x80..=0x9f => 1,
        0xdc | 0xde => 3,
        0xdd | 0xdf => 5,
        marker => panic!(
            "{label}: producer emitted non-container marker {marker:02x}; input={}",
            hex_prefix(bytes)
        ),
    }
}

/// Producer-encoded root record (map with one interned field) prefixed with
/// `wrappers` repetitions of the crate writer's own single-element list
/// header. No recursive in-memory value is built for large depths.
fn spliced_record(wrappers: usize) -> Vec<u8> {
    let mut one = TMap::default();
    one.insert(InternerKey::new(1), InnerValue::Int(7));
    let produced = InnerValue::Map(one).to_bytes().expect("producer encode");
    let empty = TMap::default();
    let produced_empty = InnerValue::Map(empty).to_bytes().expect("producer encode");
    let prefix_len = produced.len() - produced_empty.len();
    let wrapper = encode(&vec![()]).expect("producer list wrapper");
    let marker = wrapper[0];
    assert!(
        matches!(marker, 0x90..=0x9f) && marker & 0x0f == 1,
        "list wrapper marker {marker:02x}; input={}",
        hex_prefix(&wrapper)
    );
    let header_len = container_header_len(&wrapper, "list wrapper");
    let mut input = produced[..prefix_len].to_vec();
    for _ in 0..wrappers {
        input.extend_from_slice(&wrapper[..header_len]);
    }
    input.extend_from_slice(&produced[prefix_len..]);
    input
}

#[test]
fn codec_roundtrip_and_mutation_control() {
    let value = vec!["seed".to_owned(), "verify".to_owned(), "codec".to_owned()];
    let bytes = encode(&value).expect("producer encode");
    let decoded: Vec<String> = decode(&bytes).expect("accepted control");
    assert_eq!(decoded, value);
    assert_eq!(encode(&decoded).expect("canonical encode"), bytes);
}

#[test]
fn container_member_cap_refused() {
    let members = vec![0u8; 65_537];
    let bytes = encode(&members).expect("producer encode");
    let owned = bytes.clone();
    let result = guarded("members-65537".to_owned(), &bytes, move || {
        validate_lengths(&owned)
    });
    refuse(
        result.expect_err("65537 members refused"),
        "members-65537",
        &bytes,
    );
    let accepted_members = vec![0u8; 65_536];
    let accepted = encode(&accepted_members).expect("producer encode");
    let owned = accepted.clone();
    let decoded: Vec<u8> = guarded("members-65536".to_owned(), &accepted, move || {
        decode(&owned)
    })
    .expect("65536 members accepted");
    assert_eq!(decoded, accepted_members);
    let mut wide = TMap::default();
    for index in 0..65_537u64 {
        wide.insert(InternerKey::new(index), InnerValue::Int(index as i64));
    }
    let wide_bytes = InnerValue::Map(wide).to_bytes().expect("producer encode");
    let owned = wide_bytes.clone();
    let result = guarded("map-65537".to_owned(), &wide_bytes, move || {
        referenced(&owned)
    });
    refuse(
        result.expect_err("65537 map pairs refused"),
        "map-65537",
        &wide_bytes,
    );
    let bin = encode(&Bytes::new(&[0u8; 256])).expect("producer encode");
    let owned = bin.clone();
    let decoded: serde_bytes::ByteBuf =
        guarded("bin-control".to_owned(), &bin, move || decode(&owned))
            .expect("bin control accepted");
    assert_eq!(decoded.len(), 256);
}

#[test]
fn nesting_boundary_by_repetition_refused_above_cap() {
    // Depth: root map at 0, each spliced list header adds one.
    let boundary = spliced_record(62);
    let owned = boundary.clone();
    let result = guarded("depth-63-boundary".to_owned(), &boundary, move || {
        referenced(&owned)
    });
    let ids = result.expect("documented nesting bound accepted");
    assert_eq!(ids.len(), 1);
    assert!(ids.contains_key(&1));
    let beyond = spliced_record(63);
    let owned = beyond.clone();
    let result = guarded("depth-64-refused".to_owned(), &beyond, move || {
        referenced(&owned)
    });
    refuse(
        result.expect_err("one beyond nesting depth refused"),
        "depth-64-refused",
        &beyond,
    );
    let deep = spliced_record(10_000);
    let owned = deep.clone();
    let result = guarded("depth-10000-refused".to_owned(), &deep, move || {
        referenced(&owned)
    });
    refuse(
        result.expect_err("record nested by 10000 repetitions refused"),
        "depth-10000-refused",
        &deep,
    );
}

#[test]
fn duplicate_shape_id_refused() {
    // Both shapes come from the producer; the count-2 map header is parsed
    // from the producer's own output, and a produced single entry is copied
    // twice under it. No hand-typed seed or layout bytes.
    let mut one = TMap::default();
    one.insert(InternerKey::new(1), InnerValue::Int(7));
    let produced = InnerValue::Map(one).to_bytes().expect("producer encode");
    let mut two = TMap::default();
    two.insert(InternerKey::new(1), InnerValue::Int(7));
    two.insert(InternerKey::new(2), InnerValue::Int(8));
    let produced_two = InnerValue::Map(two).to_bytes().expect("producer encode");
    let two_header_len = container_header_len(&produced_two, "two-key map");
    assert_eq!(produced_two[0] & 0x0f, 2, "producer two-key map header");
    let entry_start = container_header_len(&produced, "one-key map");
    let entry = &produced[entry_start..];
    let mut duplicated = produced_two[..two_header_len].to_vec();
    duplicated.extend_from_slice(entry);
    duplicated.extend_from_slice(entry);
    let owned = duplicated.clone();
    let result = guarded("duplicate-shape-id".to_owned(), &duplicated, move || {
        referenced(&owned)
    });
    let error = result.expect_err("duplicate record field id refused");
    assert!(
        error.to_string().contains("duplicate"),
        "duplicate-shape-id; input={}",
        hex_prefix(&duplicated)
    );
    refuse(error, "duplicate-shape-id", &duplicated);
}
