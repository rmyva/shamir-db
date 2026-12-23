//! Mutation generators over accept seeds.
//!
//! Every mutation is built from the REAL seed bytes: prefixes and single
//! byte replacements operate on encoder output; count inflation PARSES the
//! real MessagePack header (fixmap `0x80..=0x8f` / fixarray `0x90..=0x9f`)
//! instead of scanning raw bytes.

use super::prng::XorShift;

/// The empty prefix and every proper prefix of `seed`.
pub(crate) fn prefixes(label: &str, seed: &[u8]) -> Vec<(String, Vec<u8>)> {
    let mut cases = vec![(format!("{label}/prefix/empty"), Vec::new())];
    for end in 1..seed.len() {
        cases.push((format!("{label}/prefix/{end}"), seed[..end].to_vec()));
    }
    cases
}

/// A single-byte replacement by `00`, `ff`, `7f`, `80` at every offset.
/// (All seeds in this lane are far below 512 bytes, so the per-offset
/// stride requirement is met trivially; flips that do not change the byte
/// are skipped.)
pub(crate) fn replacements(label: &str, seed: &[u8]) -> Vec<(String, Vec<u8>)> {
    const STROBE: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];
    let mut cases = Vec::new();
    for (offset, slot) in seed.iter().enumerate() {
        for byte in STROBE {
            if *slot == byte {
                continue;
            }
            let mut bytes = seed.to_vec();
            bytes[offset] = byte;
            cases.push((format!("{label}/byte/{offset}/{byte:02x}"), bytes));
        }
    }
    cases
}

/// MessagePack collection headers: fixmap/fixarray, map16/array16,
/// map32/array32 — their counts are parsed from the REAL seed header.
struct Header {
    is_map: bool,
    count: usize,
}

fn parse_header(seed: &[u8]) -> Option<Header> {
    let &header = seed.first()?;
    if (0x80..=0x8f).contains(&header) {
        Some(Header {
            is_map: true,
            count: (header & 0x0f) as usize,
        })
    } else if (0x90..=0x9f).contains(&header) {
        Some(Header {
            is_map: false,
            count: (header & 0x0f) as usize,
        })
    } else {
        None
    }
}

/// Header-parsed count inflation over the real seed: the seed's own
/// fixmap/fixarray count says exactly how many entries the buffer holds,
/// so `count+1` IS one above what the buffer holds. Variants: one above,
/// the maximum the fix* nibble allows, and a map32/array32 header with a
/// `u32::MAX` count. Returns empty when the seed header is not a
/// fixed-size collection.
pub(crate) fn inflated_counts(label: &str, seed: &[u8]) -> Vec<(String, Vec<u8>)> {
    let Some(header) = parse_header(seed) else {
        return Vec::new();
    };
    let mut cases = Vec::new();
    if header.count < 15 {
        let mut one_above =
            vec![((if header.is_map { 0x80 } else { 0x90 }) + header.count as u8 + 1)];
        one_above.extend_from_slice(&seed[1..]);
        cases.push((format!("{label}/count/off-0/one-above"), one_above));
    }
    // maximum the fix* field allows (nibble 15)
    let mut field_max = vec![if header.is_map { 0x8f } else { 0x9f }];
    field_max.extend_from_slice(&seed[1..]);
    cases.push((format!("{label}/count/off-0/field-max"), field_max));
    // map32/array32 (0xdf/0xdd) with u32::MAX
    let mut u32_max = vec![
        if header.is_map { 0xdf } else { 0xdd },
        0xff,
        0xff,
        0xff,
        0xff,
    ];
    u32_max.extend_from_slice(&seed[1..]);
    cases.push((format!("{label}/count/off-0/u32-max"), u32_max));
    cases
}

/// `n` pseudo-random byte strings of length in `[1, max_len]` from a fixed
/// xorshift seed.
pub(crate) fn random_strings(
    label: &str,
    prng_seed: u64,
    n: usize,
    max_len: usize,
) -> Vec<(String, Vec<u8>)> {
    let mut prng = XorShift::new(prng_seed);
    (0..n)
        .map(|i| {
            let bytes = prng.bytes(max_len);
            (format!("{label}/random/{i}"), bytes)
        })
        .collect()
}

/// Complete, encoder-produced nesting: the one-element fixarray header AND
/// the scalar terminator are both PARSED out of real `QueryValue::to_bytes`
/// output for `List([Null])` — no hand-typed header or seed byte. (The
/// previous `vec![0x91; depth]` was a TRUNCATED payload whose only decode
/// refusal was EOF, a false positive for depth-cap oracles.)
pub(crate) fn nested_fixarray(depth: usize) -> Vec<u8> {
    let one = shamir_types::types::value::QueryValue::List(vec![
        shamir_types::types::value::QueryValue::Null,
    ])
    .to_bytes()
    .expect("canonical encode of List([Null])")
    .to_vec();
    // Derive the header extent from the REAL encoder bytes: a fixarray
    // header is a single byte (0x90..=0x9f, count in the low nibble).
    let (&header, terminator) = one.split_first().expect("non-empty encoder output");
    assert!(
        (0x90..=0x9f).contains(&header) && header & 0x0f == 1,
        "unexpected encoder output for List([Null]) (expected a one-element \
         fixarray header): {one:02x?}"
    );
    assert!(
        !terminator.is_empty(),
        "scalar terminator missing from encoder output for List([Null]): {one:02x?}"
    );
    let mut out = vec![header; depth];
    out.extend_from_slice(terminator);
    out
}

/// Parsed declared-length headers: fixstr (`0xa0..=0xbf`, nibble 0..31),
/// bin8 (`0xc4`, u8), str8 (`0xd9`, u8). Anything else returns `None`.
enum Declared {
    FixStr(u8),
    U8Len(u8),
    U32Len,
}

fn parse_declared(header: u8) -> Option<Declared> {
    if (0xa0..=0xbf).contains(&header) {
        Some(Declared::FixStr(header))
    } else if header == 0xc4 || header == 0xd9 {
        Some(Declared::U8Len(header))
    } else if header == 0xc6 || header == 0xdb {
        Some(Declared::U32Len)
    } else {
        None
    }
}

/// Declared-length inflation over the REAL seed header (str/bin only, since
/// those are the MessagePack types that carry a declared length): one above
/// what the buffer holds, the maximum the field allows, and a `u32::MAX`
/// 4-byte form. Returns empty when the seed carries no such header.
pub(crate) fn inflated_declared_lengths(label: &str, seed: &[u8]) -> Vec<(String, Vec<u8>)> {
    let Some((&header, rest)) = seed.split_first() else {
        return Vec::new();
    };
    let Some(declared) = parse_declared(header) else {
        return Vec::new();
    };
    let mut cases = Vec::new();
    let mut push = |name: &str, mut bytes: Vec<u8>, payload: &[u8]| {
        bytes.extend_from_slice(payload);
        cases.push((format!("{label}/declared/{name}"), bytes));
    };
    match declared {
        Declared::FixStr(fix) => {
            let count = fix & 0x1f;
            if count < 0x1f {
                push("off-0/one-above", vec![0xa0 | (count + 1)], rest);
            }
            push("off-0/field-max-bf", vec![0xbf], rest);
            push(
                "off-0/str32-u32-max",
                vec![0xdb, 0xff, 0xff, 0xff, 0xff],
                rest,
            );
        }
        Declared::U8Len(byte) => {
            let (len_byte, payload) = match rest.split_first() {
                Some((&len, tail)) => (len, tail),
                None => (0, &[][..]),
            };
            if len_byte != 0xff {
                push("off-1/one-above", vec![byte, len_byte + 1], payload);
            }
            push("off-1/field-max-ff", vec![byte, 0xff], payload);
            let wide = if byte == 0xc4 { 0xc6 } else { 0xdb };
            push(
                "off-1/wide-u32-max",
                vec![wide, 0xff, 0xff, 0xff, 0xff],
                payload,
            );
        }
        Declared::U32Len => {}
    }
    cases
}
