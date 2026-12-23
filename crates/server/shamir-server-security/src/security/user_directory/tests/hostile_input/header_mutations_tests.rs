//! Declared-length and declared-count mutations, rewritten by PARSING the
//! real MessagePack headers of the crate-produced blob (never by scanning raw
//! payload bytes): inflated bin/string lengths, map counts and array counts
//! up to the maximum each format allows must be typed refusals BEFORE any
//! reservation. `PersistedUser` has no recursive type, so no nesting bound
//! exists to exceed; the deepest structures (root map, `kdf_params` map,
//! `roles` array) are exercised here instead.

use super::case_runner::{hex_prefix, run_case};
use super::seed::{decode, seeded_directory};

/// Byte fields whose bin8 header is inflated.
const BYTE_FIELDS: [&str; 4] = ["user_id", "salt", "stored_key", "server_key"];

/// A small structural reader for the producer-emitted MessagePack types.
/// Every span is obtained by parsing its marker and payload, never byte search.
pub(crate) struct MpReader<'a> {
    bytes: &'a [u8],
    pub(crate) at: usize,
}

impl<'a> MpReader<'a> {
    pub(crate) fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, at: 0 }
    }

    pub(crate) fn byte(&mut self) -> u8 {
        let byte = self.bytes[self.at];
        self.at += 1;
        byte
    }

    pub(crate) fn number(&mut self, width: usize) -> usize {
        let mut value = 0usize;
        for _ in 0..width {
            value = (value << 8) | self.byte() as usize;
        }
        value
    }

    fn string(&mut self) -> &'a [u8] {
        let marker = self.byte();
        let len = match marker {
            0xa0..=0xbf => (marker & 0x1f) as usize,
            0xd9 => self.number(1),
            0xda => self.number(2),
            0xdb => self.number(4),
            _ => panic!("unexpected string marker {marker:#04x}"),
        };
        let start = self.at;
        self.at += len;
        &self.bytes[start..self.at]
    }

    fn collection_count(&mut self, marker: u8, map: bool) -> usize {
        if map {
            match marker {
                0x80..=0x8f => (marker & 0x0f) as usize,
                0xde => self.number(2),
                0xdf => self.number(4),
                _ => panic!("unexpected map marker {marker:#04x}"),
            }
        } else {
            match marker {
                0x90..=0x9f => (marker & 0x0f) as usize,
                0xdc => self.number(2),
                0xdd => self.number(4),
                _ => panic!("unexpected array marker {marker:#04x}"),
            }
        }
    }

    fn skip(&mut self) {
        let marker = self.byte();
        match marker {
            0x00..=0x7f | 0xe0..=0xff | 0xc0 | 0xc2 | 0xc3 => {}
            0xa0..=0xbf => self.at += (marker & 0x1f) as usize,
            0xd9 => self.at += self.number(1),
            0xda => self.at += self.number(2),
            0xdb => self.at += self.number(4),
            0xc4 => self.at += self.number(1),
            0xc5 => self.at += self.number(2),
            0xc6 => self.at += self.number(4),
            0xcc | 0xd0 => self.at += 1,
            0xcd | 0xd1 => self.at += 2,
            0xce | 0xd2 => self.at += 4,
            0xcf | 0xd3 => self.at += 8,
            0x80..=0x8f | 0xde | 0xdf => {
                let count = self.collection_count(marker, true);
                for _ in 0..count {
                    self.skip();
                    self.skip();
                }
            }
            0x90..=0x9f | 0xdc | 0xdd => {
                let count = self.collection_count(marker, false);
                for _ in 0..count {
                    self.skip();
                }
            }
            _ => panic!("unexpected producer marker {marker:#04x}"),
        }
    }
}

/// Parse map keys in encoded order and return the value header offset.
pub(crate) fn map_value_header(blob: &[u8], wanted: &str) -> usize {
    let mut reader = MpReader::new(blob);
    let marker = reader.byte();
    let count = reader.collection_count(marker, true);
    let mut found = None;
    for _ in 0..count {
        let key = reader.string();
        let value_at = reader.at;
        if key == wanted.as_bytes() {
            found = Some(value_at);
        }
        reader.skip();
    }
    assert_eq!(
        reader.at,
        blob.len(),
        "seed map parser must consume the complete blob"
    );
    found.unwrap_or_else(|| panic!("field {wanted:?} present in encoded map"))
}

/// The root value header offset, found by parsing encoded map keys and values.
pub(crate) fn value_header_offset(blob: &[u8], field: &str) -> usize {
    map_value_header(blob, field)
}

/// Locate the first encoded string in the structurally parsed `roles` array.
fn first_role_header(blob: &[u8]) -> usize {
    let off = map_value_header(blob, "roles");
    let mut reader = MpReader {
        bytes: blob,
        at: off,
    };
    let marker = reader.byte();
    let count = reader.collection_count(marker, false);
    assert_eq!(count, 1, "seed roles array must contain one role");
    reader.at
}

fn encoded_bin_len(blob: &[u8], off: usize) -> (usize, usize) {
    let mut reader = MpReader {
        bytes: blob,
        at: off,
    };
    let marker = reader.byte();
    let len = match marker {
        0xc4 => reader.number(1),
        0xc5 => reader.number(2),
        0xc6 => reader.number(4),
        _ => panic!("expected bin marker, got {marker:#04x}"),
    };
    (len, reader.at)
}

fn encoded_fixstr_len(blob: &[u8], off: usize) -> usize {
    let mut reader = MpReader {
        bytes: blob,
        at: off,
    };
    let marker = reader.byte();
    assert!((0xa0..=0xbf).contains(&marker), "role must use fixstr");
    (marker & 0x1f) as usize
}

/// Replace the header of `old_len` bytes at `off` with `header`.
fn spliced(blob: &[u8], off: usize, old_len: usize, header: &[u8]) -> Vec<u8> {
    let mut out = blob[..off].to_vec();
    out.extend_from_slice(header);
    out.extend_from_slice(&blob[off + old_len..]);
    out
}

/// Decode `mutated` under the watchdog; `strict` cases must be typed
/// refusals, non-strict cases may decode only to the exact seed value.
fn header_case(stored: &[u8], mutated: Vec<u8>, name: &str, offset: usize, byte: u8, strict: bool) {
    let stored = stored.to_vec();
    let label = name.to_string();
    run_case(name, offset, byte, &mutated.clone(), move || {
        match decode(&mutated) {
            Err(_) => {}
            Ok(value) => {
                assert!(
                    !strict,
                    "expected typed refusal of inflated header: case {label} off \
                 {offset} byte {byte:#04x} input(hex, <=128): {}",
                    hex_prefix(&mutated)
                );
                let canonical = rmp_serde::to_vec_named(&value).expect("re-encode mutated decode");
                assert_eq!(
                    canonical,
                    stored,
                    "inflated header decoded to a changed value: case \
                 {label} off {offset} byte {byte:#04x} input(hex, <=128): {}",
                    hex_prefix(&mutated)
                );
            }
        }
    });
}

/// Inflated bin lengths for the four byte fields: one above the declared
/// length (which is what the buffer holds) and the u16/u32 maxima.
#[test]
fn inflated_bin_lengths_refuse_before_reservation() {
    let seeded = seeded_directory();
    let stored = seeded.damaged_bytes.clone();
    for field in BYTE_FIELDS {
        let off = value_header_offset(&stored, field);
        let (declared, data_at) = encoded_bin_len(&stored, off);
        assert!(
            declared <= stored.len() - data_at,
            "{field} bin payload fits remaining seed"
        );
        // One above the bytes remaining AFTER the replacement header is in
        // place: choose bin16 when the inflated length still fits u16,
        // otherwise bin32. The payload bytes are never touched.
        let one_above = |header_width: usize| {
            let new_len = stored.len() - (data_at - off) + header_width;
            let remaining = new_len - (off + header_width);
            (remaining + 1, remaining)
        };
        let (header_width, marker): (usize, u8) = {
            let (candidate, _) = one_above(3);
            if candidate <= u16::MAX as usize {
                (3, 0xc5)
            } else {
                (5, 0xc6)
            }
        };
        let (inflated, remaining) = one_above(header_width);
        assert!(
            inflated > remaining,
            "{field} declared length must exceed the remaining bytes"
        );
        assert_eq!(
            inflated,
            remaining + 1,
            "{field} declared length is exactly one above remaining"
        );
        let mut header = vec![marker];
        if marker == 0xc5 {
            header.extend_from_slice(&(inflated as u16).to_be_bytes());
        } else {
            header.extend_from_slice(&(inflated as u32).to_be_bytes());
        }
        header_case(
            &stored,
            spliced(&stored, off, data_at - off, &header),
            "bin-one-above",
            off,
            marker,
            true,
        );
        header_case(
            &stored,
            spliced(&stored, off, 2, &[0xc5, 0xff, 0xff]),
            "bin16-max",
            off,
            0xc5,
            true,
        );
        header_case(
            &stored,
            spliced(&stored, off, 2, &[0xc6, 0xff, 0xff, 0xff, 0xff]),
            "bin32-max",
            off,
            0xc6,
            true,
        );
    }
}

/// The root map count, parsed from the real fixmap header: one above the
/// declared entry count, u16::MAX and u32::MAX all refuse.
#[test]
fn inflated_root_map_counts_refuse() {
    let seeded = seeded_directory();
    let stored = seeded.damaged_bytes.clone();
    let root = value_header_offset(&stored, "user_id");
    let mut reader = MpReader::new(&stored);
    let marker = reader.byte();
    let count = reader.collection_count(marker, true);
    assert!(root > 0 && count > 0, "parsed root map contains fields");
    header_case(
        &stored,
        spliced(&stored, 0, 1, &[0xde, 0x00, (count + 1) as u8]),
        "map16-one-above",
        0,
        0xde,
        true,
    );
    header_case(
        &stored,
        spliced(&stored, 0, 1, &[0xde, 0xff, 0xff]),
        "map16-max",
        0,
        0xde,
        true,
    );
    header_case(
        &stored,
        spliced(&stored, 0, 1, &[0xdf, 0xff, 0xff, 0xff, 0xff]),
        "map32-max",
        0,
        0xdf,
        true,
    );
}

/// The `kdf_params` sub-map count, parsed from its real fixmap header.
#[test]
fn inflated_kdf_params_map_counts_refuse() {
    let seeded = seeded_directory();
    let stored = seeded.damaged_bytes.clone();
    let kdf_off = value_header_offset(&stored, "kdf_params");
    let mut kdf_reader = MpReader {
        bytes: &stored,
        at: kdf_off,
    };
    let kdf_marker = kdf_reader.byte();
    let count = kdf_reader.collection_count(kdf_marker, true);
    header_case(
        &stored,
        spliced(&stored, kdf_off, 1, &[0xde, 0x00, (count + 1) as u8]),
        "kdf-map16-one-above",
        kdf_off,
        0xde,
        true,
    );
    header_case(
        &stored,
        spliced(&stored, kdf_off, 1, &[0xde, 0xff, 0xff]),
        "kdf-map16-max",
        kdf_off,
        0xde,
        true,
    );
    header_case(
        &stored,
        spliced(&stored, kdf_off, 1, &[0xdf, 0xff, 0xff, 0xff, 0xff]),
        "kdf-map32-max",
        kdf_off,
        0xdf,
        true,
    );
}

/// The `roles` array count and the role string length, parsed from their
/// real fixarray/fixstr headers.
#[test]
fn inflated_roles_array_and_string_lengths_refuse() {
    let seeded = seeded_directory();
    let stored = seeded.damaged_bytes.clone();
    let off = value_header_offset(&stored, "roles");
    let mut roles_reader = MpReader {
        bytes: &stored,
        at: off,
    };
    let roles_marker = roles_reader.byte();
    let count = roles_reader.collection_count(roles_marker, false);
    assert_eq!(count, 1, "roles must contain one seeded element");
    header_case(
        &stored,
        spliced(&stored, off, 1, &[0xdc, 0x00, 0x02]),
        "roles-array16-one-above",
        off,
        0xdc,
        true,
    );
    header_case(
        &stored,
        spliced(&stored, off, 1, &[0xdc, 0xff, 0xff]),
        "roles-array16-max",
        off,
        0xdc,
        true,
    );
    header_case(
        &stored,
        spliced(&stored, off, 1, &[0xdd, 0xff, 0xff, 0xff, 0xff]),
        "roles-array32-max",
        off,
        0xdd,
        true,
    );
    let str_off = first_role_header(&stored);
    let len = encoded_fixstr_len(&stored, str_off);
    let role_payload = str_off + 1;
    let role_payload_end = role_payload + len;
    assert!(
        role_payload_end <= stored.len(),
        "parsed role payload fits stored record"
    );
    let available = stored.len() - role_payload;
    let over = u8::try_from(available + 1).expect("role remaining bytes fit str8");
    assert!(
        over as usize > available,
        "role str8 length exceeds remaining bytes"
    );
    let replace_role_header = |replacement: &[u8]| {
        let mut out = stored[..str_off].to_vec();
        out.extend_from_slice(replacement);
        out.extend_from_slice(&stored[role_payload..role_payload_end]);
        out.extend_from_slice(&stored[role_payload_end..]);
        out
    };
    header_case(
        &stored,
        replace_role_header(&[0xd9, over]),
        "role-str8-one-above",
        str_off,
        0xd9,
        true,
    );
    header_case(
        &stored,
        spliced(&stored, str_off, 1, &[0xda, 0xff, 0xff]),
        "role-str16-max",
        str_off,
        0xda,
        true,
    );
    header_case(
        &stored,
        spliced(&stored, str_off, 1, &[0xdb, 0xff, 0xff, 0xff, 0xff]),
        "role-str32-max",
        str_off,
        0xdb,
        true,
    );
}
