use crate::replication_seed::codec::{decode, encode};
use crate::replication_seed::tests::hostile_input::watchdog::{guarded, hex_prefix};
use crate::replication_seed::validate_lengths::validate_lengths;
use crate::replication_seed::SeedError;

const REPLACEMENTS: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];

fn refuse(error: SeedError, case: &str, input: &[u8]) {
    assert!(
        matches!(error, SeedError::Invalid(_)),
        "{case}; input={}",
        hex_prefix(input)
    );
}

fn next(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state
}

#[test]
fn codec_prefix_replacement_and_trailing_matrix() {
    let value = vec!["seed".to_owned(), "verify".to_owned(), "codec".to_owned()];
    let bytes = encode(&value).expect("producer encode");
    let decoded: Vec<String> = decode(&bytes).expect("accepted control");
    assert_eq!(decoded, value);
    assert_eq!(encode(&decoded).expect("canonical encode"), bytes);
    for end in 0..bytes.len() {
        let input = &bytes[..end];
        let case = format!("prefix-{end}");
        let owned = input.to_vec();
        let result = guarded(case.clone(), input, move || decode::<Vec<String>>(&owned));
        refuse(result.expect_err("proper prefix refused"), &case, input);
    }
    for (offset, original) in bytes.iter().copied().enumerate() {
        for replacement in REPLACEMENTS {
            if replacement == original {
                continue;
            }
            let mut input = bytes.clone();
            input[offset] = replacement;
            let case = format!("replace offset={offset} byte={replacement:02x}");
            let owned = input.clone();
            let result = guarded(case.clone(), &input, move || decode::<Vec<String>>(&owned));
            match result {
                Ok(observed) => assert_eq!(
                    observed,
                    value,
                    "{case}; damaged input verified as success; input={}",
                    hex_prefix(&input)
                ),
                Err(error) => refuse(error, &case, &input),
            }
        }
    }
    let mut trailing = bytes.clone();
    trailing.extend(encode(&"trailing".to_owned()).expect("producer encode"));
    let case = "trailing".to_owned();
    let owned = trailing.clone();
    let result = guarded(case.clone(), &trailing, move || {
        decode::<Vec<String>>(&owned)
    });
    refuse(
        result.expect_err("trailing bytes refused"),
        &case,
        &trailing,
    );
}

#[test]
fn deterministic_prng_mutations_all_asserted() {
    let seed = encode(&vec!["shape".to_owned()]).expect("producer encode");
    let control: Vec<String> = decode(&seed).expect("accepted control");
    assert_eq!(control, vec!["shape".to_owned()]);
    let mut state = 0x9e3779b97f4a7c15u64;
    for case in 0..128 {
        let mut input = seed.clone();
        let mut flipped = 0usize;
        for byte in &mut input {
            if next(&mut state) & 7 == 0 {
                *byte ^= state as u8;
                flipped += 1;
            }
        }
        let case = format!("prng-mutation-{case}-flips-{flipped}");
        let owned = input.clone();
        let result = guarded(case.clone(), &input, move || decode::<Vec<String>>(&owned));
        match result {
            Ok(observed) => assert_eq!(observed, control, "{case}; input={}", hex_prefix(&input)),
            Err(error) => refuse(error, &case, &input),
        }
    }
}

#[test]
fn deterministic_prng_random_vectors_are_typed() {
    let mut state = 0x243f6a8885a308d3u64;
    for case in 0..64 {
        let len = 1 + (next(&mut state) % 256) as usize;
        let mut input = Vec::with_capacity(len);
        for _ in 0..len {
            input.push(next(&mut state) as u8);
        }
        let case = format!("prng-vector-{case}-len-{len}");
        let owned = input.clone();
        let result = guarded(case.clone(), &input, move || decode::<Vec<String>>(&owned));
        match result {
            Ok(_) => panic!(
                "{case}; random vector decoded as a success; input={}",
                hex_prefix(&input)
            ),
            Err(error) => refuse(error, &case, &input),
        }
    }
}

/// Parse the declared length field of a producer-encoded root header:
/// returns (field offset, field width in bytes, declared value).
fn declared_field(bytes: &[u8], expected: &str) -> (usize, usize, u64) {
    let marker = bytes[0];
    let (offset, width, name) = match marker {
        0xc4 => (1usize, 1usize, "bin8"),
        0xc5 => (2, 2, "bin16"),
        0xc6 => (3, 4, "bin32"),
        0xd9 => (1, 1, "str8"),
        0xda => (1, 2, "str16"),
        0xdb => (1, 4, "str32"),
        0xdc => (1, 2, "array16"),
        0xdd => (1, 4, "array32"),
        0xde => (1, 2, "map16"),
        0xdf => (1, 4, "map32"),
        marker => panic!(
            "{expected}: producer marker {marker:02x} declares no length field; input={}",
            hex_prefix(bytes)
        ),
    };
    assert_eq!(
        name,
        expected,
        "producer header kind {name} input={}",
        hex_prefix(bytes)
    );
    let mut declared = 0u64;
    for index in 0..width {
        declared = (declared << 8) | u64::from(bytes[offset + index]);
    }
    (offset, width, declared)
}

/// Rewrite only the parsed length field of the producer header.
fn rewritten(base: &[u8], field: (usize, usize), value: u64) -> Vec<u8> {
    let (offset, width) = field;
    let mut input = base.to_vec();
    for index in 0..width {
        input[offset + index] = (value >> (8 * (width - 1 - index))) as u8;
    }
    input
}

#[test]
fn declared_lengths_refused_against_remaining_bytes() {
    // Authentic producer outputs for every declared-length form:
    // bin32 (65,536-byte binary), str8, str16, array16, map16.
    let bin = encode(&serde_bytes::Bytes::new(&vec![0u8; 65_536])).expect("producer encode");
    let str_short = encode(&"s".repeat(200)).expect("producer encode");
    let str_long = encode(&"s".repeat(300)).expect("producer encode");
    let names = vec!["n000".to_owned(), "n001".to_owned()];
    let array = encode(&vec![names; 350]).expect("producer encode");
    let mut map_source = std::collections::BTreeMap::new();
    for index in 0..700u64 {
        map_source.insert(index, index.to_string());
    }
    let map = encode(&map_source).expect("producer encode");
    for (name, base, expected) in [
        ("bin32", &bin, "bin32"),
        ("str8", &str_short, "str8"),
        ("str16", &str_long, "str16"),
        ("array16", &array, "array16"),
        ("map16", &map, "map16"),
    ] {
        let field = declared_field(base, expected);
        let bounds = (field.0, field.1);
        // One above what the buffer can actually hold after the header:
        // payload+1 for bin/str, elements+1 for arrays, pairs+1 for maps
        // (2*pairs > remaining), derived from the parsed field position.
        let remaining = base.len() - bounds.0 - bounds.1;
        let one_beyond = if expected.starts_with("map") {
            remaining as u64 / 2 + 1
        } else {
            remaining as u64 + 1
        };
        let mut cases = vec![
            ("one-beyond", rewritten(base, bounds, one_beyond)),
            ("max", rewritten(base, bounds, (1u64 << (8 * field.1)) - 1)),
        ];
        if field.1 == 4 {
            cases.push(("u32max", rewritten(base, bounds, u32::MAX as u64)));
        }
        for (kind, input) in cases {
            let case = format!("declared-{name}-{kind}");
            let owned = input.clone();
            let result = guarded(case.clone(), &input, move || validate_lengths(&owned));
            refuse(
                result.expect_err("declared length beyond remaining refused"),
                &case,
                &input,
            );
        }
    }
}
