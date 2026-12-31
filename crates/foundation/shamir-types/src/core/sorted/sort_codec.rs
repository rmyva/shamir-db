//! Order-preserving binary encoding for scalar values.
//!
//! Used by sorted indexes: the physical KV key derived from an indexed
//! value sorts under standard byte comparison the same way the value
//! itself sorts under its native ordering. Once that property holds,
//! the storage layer's B-tree gives us range / order / min-max for
//! free — we don't need a "sorted index" subsystem in the engine, just
//! the right key encoding.
//!
//! Each encoder writes a self-delimiting prefix-byte tag so different
//! value types interleave correctly in a single index (mainly relevant
//! for composite indexes; single-typed columns also benefit because
//! null sorts cleanly to one end).
//!
//! Order across types: `Null < Bool < Int < Float < String`. Inside a
//! type the native order is preserved.
//!
//! Encoding details per type:
//!
//! - `Null` — single tag byte `0x10`.
//! - `Bool` — tag `0x20`, then `0u8` for `false`, `1u8` for `true`.
//! - `i64` — tag `0x30`, then big-endian bytes with the sign bit XORed:
//!   the trick that makes two's-complement integers sort correctly as
//!   unsigned bytes. Negative numbers compare less than zero, etc.
//! - `u64` — tag `0x35`, then big-endian bytes (already orders correctly).
//! - `f64` — tag `0x40`. NaN excluded (refuse to encode); for finite
//!   floats, flip all bits if sign-bit set, otherwise flip just the
//!   sign bit. Encodes the IEEE-754 total order without NaN.
//! - `String` — tag `0x50`, then raw UTF-8 bytes (UTF-8 sorts
//!   lexicographically by code point, which matches Rust's `String`
//!   ord).
//! - `Bytes` — tag `0x60`, then raw bytes.
//!
//! Compose by concatenation: `encode(a) || encode(b) || ...` for a
//! composite key.

#![allow(clippy::module_name_repetitions)]

use std::cmp::Ordering;

use num_bigint::{BigInt, Sign};

const TAG_NULL: u8 = 0x10;
const TAG_BOOL: u8 = 0x20;
const TAG_I64: u8 = 0x30;
const TAG_U64: u8 = 0x35;
const TAG_F64: u8 = 0x40;
const TAG_STR: u8 = 0x50;
const TAG_BYTES: u8 = 0x60;

/// Every tag, ascending; the next byte after each is unused.
const TAGS: [u8; 7] = [
    TAG_NULL, TAG_BOOL, TAG_I64, TAG_U64, TAG_F64, TAG_STR, TAG_BYTES,
];

/// The smallest integer stored under [`TAG_U64`].
const FIRST_BIG: u64 = 1 << 63;

#[derive(Debug, thiserror::Error)]
pub enum SortCodecError {
    #[error("NaN cannot be encoded into an order-preserving key")]
    NaN,
}

/// Encode a null marker.
pub fn encode_null(buf: &mut Vec<u8>) {
    buf.push(TAG_NULL);
}

/// Encode a boolean.
pub fn encode_bool(buf: &mut Vec<u8>, b: bool) {
    buf.push(TAG_BOOL);
    buf.push(if b { 1 } else { 0 });
}

/// Encode a signed integer. Two's-complement sign-flip trick lets the
/// byte-order match the integer order.
pub fn encode_i64(buf: &mut Vec<u8>, v: i64) {
    buf.push(TAG_I64);
    let bits = (v as u64) ^ (1u64 << 63);
    buf.extend_from_slice(&bits.to_be_bytes());
}

/// Encode an unsigned integer.
pub fn encode_u64(buf: &mut Vec<u8>, v: u64) {
    buf.push(TAG_U64);
    buf.extend_from_slice(&v.to_be_bytes());
}

/// Encode a finite f64. Refuses NaN.
pub fn encode_f64(buf: &mut Vec<u8>, v: f64) -> Result<(), SortCodecError> {
    if v.is_nan() {
        return Err(SortCodecError::NaN);
    }
    buf.push(TAG_F64);
    let mut bits = v.to_bits();
    // IEEE-754 sortable transform: if sign bit set (negative), flip
    // every bit; otherwise flip only the sign bit. Result is a u64
    // whose unsigned byte order matches the float's numeric order.
    if (bits >> 63) & 1 == 1 {
        bits = !bits;
    } else {
        bits ^= 1u64 << 63;
    }
    buf.extend_from_slice(&bits.to_be_bytes());
    Ok(())
}

/// Encode a string with a self-delimiting, order-preserving wrapping.
///
/// Raw UTF-8 already sorts lexicographically, but in a sorted-index
/// physical key the encoded value is followed by a record_id suffix:
/// `prefix || encode_str(s) || record_id`. Without a terminator,
/// `"a"||rid_X` and `"aa"||rid_Y` collide on byte ordering whenever
/// rid_X[0] > 'a' = 0x61, because raw UTF-8 has no marker for "the
/// value ended here".
///
/// Encoding shape: escape every literal `0x00` in the UTF-8 bytes as
/// `0x00 0x01`, then append a `0x00 0x00` terminator. The escape
/// sequence is strictly greater than the terminator byte-wise, so the
/// terminator is unique and the original lexicographic order is
/// preserved. Subsequent bytes (e.g. a record_id suffix) compare AFTER
/// the terminator, so two distinct values can never have their order
/// flipped by their suffix.
pub fn encode_str(buf: &mut Vec<u8>, s: &str) {
    buf.push(TAG_STR);
    // Reserve: best-case no nulls → s.len() + 2 (terminator).
    buf.reserve(s.len() + 2);
    let bytes = s.as_bytes();
    let mut start = 0;
    for (i, &b) in bytes.iter().enumerate() {
        if b == 0x00 {
            buf.extend_from_slice(&bytes[start..i]);
            buf.push(0x00);
            buf.push(0x01);
            start = i + 1;
        }
    }
    buf.extend_from_slice(&bytes[start..]);
    buf.push(0x00);
    buf.push(0x00);
}

/// Encode raw bytes. Same self-delimiting wrap as `encode_str` — see
/// the doc-comment there for the reason and the encoding shape.
pub fn encode_bytes(buf: &mut Vec<u8>, b: &[u8]) {
    buf.push(TAG_BYTES);
    // Reserve: best-case no nulls → b.len() + 2 (terminator).
    buf.reserve(b.len() + 2);
    let mut start = 0;
    for (i, &byte) in b.iter().enumerate() {
        if byte == 0x00 {
            buf.extend_from_slice(&b[start..i]);
            buf.push(0x00);
            buf.push(0x01);
            start = i + 1;
        }
    }
    buf.extend_from_slice(&b[start..]);
    buf.push(0x00);
    buf.push(0x00);
}

// ----------------------------------------------------------------------------
// Numbers across tags
//
// The bytes order every signed integer before every unsigned one and both
// before every float; values order by number. Readers use these helpers so a
// key range answers what a comparison of the values answers.
// ----------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum Number {
    Int(i128),
    Float(f64),
}

fn number(key: &[u8]) -> Option<Number> {
    let (&tag, payload) = key.split_first()?;
    let bits = u64::from_be_bytes(payload.try_into().ok()?);
    match tag {
        TAG_I64 => Some(Number::Int(i128::from((bits ^ (1 << 63)) as i64))),
        TAG_U64 => Some(Number::Int(i128::from(bits))),
        TAG_F64 => Some(Number::Float(f64::from_bits(if bits >> 63 == 1 {
            bits ^ (1 << 63)
        } else {
            !bits
        }))),
        _ => None,
    }
}

/// Exact order of an integer of at most 64 bits (or a saturated bound) and a
/// non-NaN float.
fn int_float(i: i128, f: f64) -> Ordering {
    let floor = f.floor();
    // `as` saturates, far outside every stored integer.
    match i.cmp(&(floor as i128)) {
        Ordering::Equal if f > floor => Ordering::Less,
        order => order,
    }
}

/// Whether an encoded key holds a null.
pub fn is_null(key: &[u8]) -> bool {
    key == [TAG_NULL]
}

/// Half-open key segments of the families no comparison crosses: null,
/// boolean, number, text, bytes.
pub fn family_segments() -> [(Vec<u8>, Vec<u8>); 5] {
    [
        (TAG_NULL, TAG_NULL),
        (TAG_BOOL, TAG_BOOL),
        (TAG_I64, TAG_F64),
        (TAG_STR, TAG_STR),
        (TAG_BYTES, TAG_BYTES),
    ]
    .map(|(first, last)| (vec![first], vec![last + 1]))
}

/// Whether an encoded key holds a number.
pub fn is_number(key: &[u8]) -> bool {
    number(key).is_some()
}

/// Whether keys under `tag` hold numbers.
pub fn is_number_tag(tag: u8) -> bool {
    matches!(tag, TAG_I64 | TAG_U64 | TAG_F64)
}

/// Order of two encoded values: numbers by value, everything else by bytes.
pub fn compare_keys(a: &[u8], b: &[u8]) -> Ordering {
    match (number(a), number(b)) {
        (Some(Number::Int(x)), Some(Number::Int(y))) => x.cmp(&y),
        (Some(Number::Int(x)), Some(Number::Float(y))) => int_float(x, y),
        (Some(Number::Float(x)), Some(Number::Int(y))) => int_float(y, x).reverse(),
        (Some(Number::Float(x)), Some(Number::Float(y))) => {
            x.partial_cmp(&y).unwrap_or(Ordering::Equal)
        }
        _ => a.cmp(b),
    }
}

/// The number a bound stands for against a stored integer above `i64::MAX`,
/// which also compares with the text of an integer.
fn big_bound(bound: &[u8]) -> Option<Number> {
    if let Some(n) = number(bound) {
        return Some(n);
    }
    let text = bound.strip_prefix(&[TAG_STR])?.strip_suffix(&[0, 0])?;
    let text = std::str::from_utf8(text).ok()?;
    // `BigInt` skips `_`, which is no part of a number.
    let n: BigInt = (!text.contains('_')).then(|| text.parse().ok())??;
    let saturated = if n.sign() == Sign::Minus {
        i128::MIN
    } else {
        i128::MAX
    };
    Some(Number::Int(i128::try_from(&n).unwrap_or(saturated)))
}

/// `2^64`, the first float past every stored integer.
const PAST_U64: f64 = 18_446_744_073_709_551_616.0;

fn unsigned_key(v: u64) -> Vec<u8> {
    let mut key = Vec::with_capacity(9);
    encode_u64(&mut key, v);
    key
}

/// The outermost key of class `tag` on one side of `bound`; `None` when no
/// value of the class can satisfy it.
fn class_bound(tag: u8, bound: &[u8], lower: bool) -> Option<Vec<u8>> {
    let whole = || vec![if lower { tag } else { tag + 1 }];
    match tag {
        TAG_I64 => {
            let n = match number(bound)? {
                Number::Int(n) => n,
                Number::Float(f) => (if lower { f.ceil() } else { f.floor() }) as i128,
            };
            match i64::try_from(n) {
                Ok(n) => {
                    let mut key = Vec::with_capacity(9);
                    encode_i64(&mut key, n);
                    Some(key)
                }
                Err(_) => ((n < 0) == lower).then(whole),
            }
        }
        TAG_U64 => match big_bound(bound)? {
            Number::Int(n) => match u64::try_from(n) {
                Ok(n) if n >= FIRST_BIG => Some(unsigned_key(n)),
                Ok(_) => lower.then(whole),
                Err(_) => ((n < 0) == lower).then(whole),
            },
            // `as` saturates a negative float to 0.
            Number::Float(f) if lower => {
                let first = f.ceil();
                (first < PAST_U64).then(|| unsigned_key((first as u64).max(FIRST_BIG)))
            }
            Number::Float(f) => {
                let last = f.floor();
                if last >= PAST_U64 {
                    Some(whole())
                } else {
                    (last >= FIRST_BIG as f64).then(|| unsigned_key(last as u64))
                }
            }
        },
        TAG_F64 => {
            let mut f = match number(bound)? {
                Number::Float(f) => f,
                Number::Int(n) => {
                    let near = n as f64;
                    match int_float(n, near) {
                        Ordering::Greater if lower => near.next_up(),
                        Ordering::Less if !lower => near.next_down(),
                        _ => near,
                    }
                }
            };
            if f == 0.0 {
                // Both zeros are one number.
                f = if lower { -0.0 } else { 0.0 };
            }
            let mut key = Vec::with_capacity(9);
            encode_f64(&mut key, f).ok()?;
            Some(key)
        }
        _ => (bound.first() == Some(&tag)).then(|| bound.to_vec()),
    }
}

/// Inclusive key ranges, ascending by tag, that hold exactly the values a
/// comparison with these bounds can match. A missing side is open within the
/// types the other side compares with; with neither, every class is listed.
pub fn comparison_ranges(lower: Option<&[u8]>, upper: Option<&[u8]>) -> Vec<(Vec<u8>, Vec<u8>)> {
    TAGS.iter()
        .filter_map(|&tag| {
            let low = match lower {
                Some(bound) => class_bound(tag, bound, true)?,
                None => vec![tag],
            };
            let high = match upper {
                Some(bound) => class_bound(tag, bound, false)?,
                None => vec![tag + 1],
            };
            (low <= high).then_some((low, high))
        })
        .collect()
}

/// Half-open key segments that list every value in order: the groups follow
/// each other, and the segments of one group are merged by [`compare_keys`].
/// `-0.0` and `0.0` differ in bytes, so each side of them is its own segment.
pub fn ordered_segments() -> [Vec<(Vec<u8>, Vec<u8>)>; 3] {
    let mut zero = Vec::with_capacity(9);
    zero.push(TAG_F64);
    zero.extend_from_slice(&FIRST_BIG.to_be_bytes());
    [
        vec![(Vec::new(), vec![TAG_I64])],
        vec![
            (vec![TAG_I64], vec![TAG_F64]),
            (vec![TAG_F64], zero.clone()),
            (zero, vec![TAG_F64 + 1]),
        ],
        vec![(vec![TAG_F64 + 1], vec![0xFF; 64])],
    ]
}
