use super::super::{check_numeric_root, RootRefusal};

/// One sampled root-admission expectation.
struct Sample<'a> {
    name: &'a str,
    body: &'a [u8],
    expected: Result<(), RootRefusal>,
}

/// Run every sample and aggregate all failures into a single message
/// instead of panicking at the first mismatch.
fn run_samples(samples: &[Sample<'_>]) {
    let failures: Vec<String> = samples
        .iter()
        .filter_map(|sample| {
            let actual = check_numeric_root(sample.body);
            if actual == sample.expected {
                None
            } else {
                Some(format!(
                    "{}: bytes {:02x?} => expected {:?}, got {:?}",
                    sample.name, sample.body, sample.expected, actual
                ))
            }
        })
        .collect();
    assert!(
        failures.is_empty(),
        "{} of {} root samples failed:\n{}",
        failures.len(),
        samples.len(),
        failures.join("\n")
    );
}

#[test]
fn text_keyed_fixmap_is_refused() {
    // fixmap(1) with fixstr key "op" (0xa2 6f 70) and fixstr value "ping".
    run_samples(&[Sample {
        name: "fixmap one entry, fixstr key \"op\"",
        body: &[0x81, 0xa2, 0x6f, 0x70, 0xa4, 0x70, 0x69, 0x6e, 0x67],
        expected: Err(RootRefusal::TextKeys),
    }]);
}

#[test]
fn text_key_markers_are_refused() {
    run_samples(&[
        // fixmap(1) with str8 key.
        Sample {
            name: "fixmap with str8 first key",
            body: &[0x81, 0xd9, 0x01, 0x61, 0xf6],
            expected: Err(RootRefusal::TextKeys),
        },
        // map16(1) with str16 key.
        Sample {
            name: "map16 with str16 first key",
            body: &[0xde, 0x00, 0x01, 0xda, 0x00, 0x01, 0x62, 0xf6],
            expected: Err(RootRefusal::TextKeys),
        },
        // map32(1) with str32 key.
        Sample {
            name: "map32 with str32 first key",
            body: &[
                0xdf, 0x00, 0x00, 0x00, 0x01, 0xdb, 0x00, 0x00, 0x00, 0x01, 0x63, 0xf6,
            ],
            expected: Err(RootRefusal::TextKeys),
        },
    ]);
}

#[test]
fn numeric_map_first_keys_are_admitted() {
    run_samples(&[
        // fixmap(1) whose first key is positive fixint 0.
        Sample {
            name: "fixmap with fixint first key",
            body: &[0x81, 0x00, 0xf6],
            expected: Ok(()),
        },
        // fixmap(1) whose first key is uint8.
        Sample {
            name: "fixmap with uint8 first key",
            body: &[0x81, 0xcc, 0x2a, 0xf6],
            expected: Ok(()),
        },
        // map16(1) whose first key is uint16.
        Sample {
            name: "map16 with uint16 first key",
            body: &[0xde, 0x00, 0x01, 0xcd, 0x01, 0xf4, 0xf6],
            expected: Ok(()),
        },
        // map32(1) whose first key is uint32.
        Sample {
            name: "map32 with uint32 first key",
            body: &[
                0xdf, 0x00, 0x00, 0x00, 0x01, 0xce, 0x00, 0x01, 0x00, 0x00, 0xf6,
            ],
            expected: Ok(()),
        },
        // fixmap(1) whose first key is uint64.
        Sample {
            name: "fixmap with uint64 first key",
            body: &[
                0x81, 0xcf, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0xf6,
            ],
            expected: Ok(()),
        },
    ]);
}

#[test]
fn bare_unsigned_root_is_admitted() {
    run_samples(&[
        // 0x00: positive fixint zero.
        Sample {
            name: "bare unit id fixint 0",
            body: &[0x00],
            expected: Ok(()),
        },
        // 0x15: positive fixint 21.
        Sample {
            name: "bare unit id fixint 21",
            body: &[0x15],
            expected: Ok(()),
        },
        // 0x7f: positive fixint 127 (top of the fixint range).
        Sample {
            name: "bare fixint 127",
            body: &[0x7f],
            expected: Ok(()),
        },
        // 0xcc 0x7f: uint8.
        Sample {
            name: "bare uint8 id",
            body: &[0xcc, 0x7f],
            expected: Ok(()),
        },
        // 0xcd 0x01 0xf4: uint16.
        Sample {
            name: "bare uint16 id",
            body: &[0xcd, 0x01, 0xf4],
            expected: Ok(()),
        },
        // 0xce ..: uint32.
        Sample {
            name: "bare uint32 id",
            body: &[0xce, 0x00, 0x00, 0x01, 0x00],
            expected: Ok(()),
        },
        // 0xcf ..: uint64.
        Sample {
            name: "bare uint64 id",
            body: &[0xcf, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00],
            expected: Ok(()),
        },
    ]);
}

#[test]
fn empty_map_is_rejected() {
    run_samples(&[
        Sample {
            name: "empty fixmap",
            body: &[0x80],
            expected: Err(RootRefusal::EmptyMap),
        },
        Sample {
            name: "empty map16",
            body: &[0xde, 0x00, 0x00],
            expected: Err(RootRefusal::EmptyMap),
        },
        Sample {
            name: "empty map32",
            body: &[0xdf, 0x00, 0x00, 0x00, 0x00],
            expected: Err(RootRefusal::EmptyMap),
        },
    ]);
}

#[test]
fn unclassifiable_roots_are_rejected() {
    run_samples(&[
        // 0xc0: nil.
        Sample {
            name: "nil root",
            body: &[0xc0],
            expected: Err(RootRefusal::NotMapOrUnsigned),
        },
        // 0x93: array of 3.
        Sample {
            name: "array root",
            body: &[0x93, 0x01, 0x02, 0x03],
            expected: Err(RootRefusal::NotMapOrUnsigned),
        },
        // 0xa3 61 62 63: fixstr "abc" root.
        Sample {
            name: "string root",
            body: &[0xa3, 0x61, 0x62, 0x63],
            expected: Err(RootRefusal::NotMapOrUnsigned),
        },
        // 0xe0: negative fixint root.
        Sample {
            name: "negative fixint root",
            body: &[0xe0],
            expected: Err(RootRefusal::NotMapOrUnsigned),
        },
        // 0xc2: false.
        Sample {
            name: "bool root",
            body: &[0xc2],
            expected: Err(RootRefusal::NotMapOrUnsigned),
        },
    ]);
}

#[test]
fn truncated_map_headers_are_rejected() {
    run_samples(&[
        Sample {
            name: "map16 missing first length byte",
            body: &[0xde],
            expected: Err(RootRefusal::TruncatedHeader),
        },
        Sample {
            name: "map16 missing second length byte",
            body: &[0xde, 0x00],
            expected: Err(RootRefusal::TruncatedHeader),
        },
        Sample {
            name: "map16 missing first key",
            body: &[0xde, 0x00, 0x01],
            expected: Err(RootRefusal::TruncatedHeader),
        },
        Sample {
            name: "map32 missing partial length",
            body: &[0xdf, 0x00, 0x00, 0x00],
            expected: Err(RootRefusal::TruncatedHeader),
        },
        Sample {
            name: "map32 missing first key",
            body: &[0xdf, 0x00, 0x00, 0x00, 0x01],
            expected: Err(RootRefusal::TruncatedHeader),
        },
    ]);
}

#[test]
fn empty_body_is_rejected() {
    run_samples(&[Sample {
        name: "empty body",
        body: &[],
        expected: Err(RootRefusal::EmptyBody),
    }]);
}

#[test]
fn unclassifiable_first_keys_are_rejected() {
    run_samples(&[
        // fixmap(1) whose first key is bin8 0xc4 with two payload bytes.
        Sample {
            name: "first key is bin8",
            body: &[0x81, 0xc4, 0x02, 0x01, 0x02, 0xf6],
            expected: Err(RootRefusal::UnclassifiableFirstKey),
        },
        // fixmap(1) whose first key is bin16 0xc5.
        Sample {
            name: "first key is bin16",
            body: &[0x81, 0xc5, 0x00, 0x01, 0x01, 0xf6],
            expected: Err(RootRefusal::UnclassifiableFirstKey),
        },
        // fixmap(1) whose first key is bin32 0xc6.
        Sample {
            name: "first key is bin32",
            body: &[0x81, 0xc6, 0x00, 0x00, 0x00, 0x01, 0x01, 0xf6],
            expected: Err(RootRefusal::UnclassifiableFirstKey),
        },
        // fixmap(1) whose first key is a negative fixint 0xe0 (-1).
        Sample {
            name: "first key is negative fixint",
            body: &[0x81, 0xe0, 0xf6],
            expected: Err(RootRefusal::UnclassifiableFirstKey),
        },
        // fixmap(1) whose first key is an array.
        Sample {
            name: "first key is array",
            body: &[0x81, 0x90, 0xf6],
            expected: Err(RootRefusal::UnclassifiableFirstKey),
        },
        // fixmap(1) whose first key is nil.
        Sample {
            name: "first key is nil",
            body: &[0x81, 0xc0, 0xf6],
            expected: Err(RootRefusal::UnclassifiableFirstKey),
        },
    ]);
}

#[test]
fn mixed_maps_are_judged_by_the_first_key_only() {
    run_samples(&[
        // First key is a string, the second numeric (mixed): refused at the root.
        Sample {
            name: "text map with later numeric key",
            body: &[0x82, 0xa1, 0x61, 0x01, 0x02, 0x03],
            expected: Err(RootRefusal::TextKeys),
        },
        // First key is numeric, the second a string (mixed): admitted here and
        // left to the strict decoder.
        Sample {
            name: "numeric map with later string key",
            body: &[0x82, 0x01, 0xc0, 0xa1, 0x62, 0xc0],
            expected: Ok(()),
        },
        // Mixed via extended widths: first key str8, later key uint8.
        Sample {
            name: "text map with later uint8 key",
            body: &[0x82, 0xd9, 0x01, 0x61, 0xc0, 0xcc, 0x05, 0xc0],
            expected: Err(RootRefusal::TextKeys),
        },
    ]);
}
