//! Binary module builder for malformed cases: every byte is computed from
//! named parts, never typed as a hex literal.

/// The four magic bytes of a core WebAssembly module.
pub(crate) const MAGIC: [u8; 4] = [0x00, b'a', b's', b'm'];

/// The only module version this format has.
pub(crate) const VERSION: [u8; 4] = [0x01, 0x00, 0x00, 0x00];

/// Section ids used by the malformed cases.
pub(crate) const TYPE_SECTION: u8 = 1;
pub(crate) const IMPORT_SECTION: u8 = 2;
pub(crate) const FUNCTION_SECTION: u8 = 3;
pub(crate) const MEMORY_SECTION: u8 = 5;
pub(crate) const CUSTOM_SECTION: u8 = 0;
pub(crate) const START_SECTION: u8 = 8;

/// The highest value a `u32` LEB128 field can declare.
pub(crate) const U32_MAX: u64 = u32::MAX as u64;

/// Import entry kind byte: a function import.
pub(crate) const FUNC_IMPORT_KIND: u8 = 0x00;

/// Type index zero, the only type the malformed fixtures declare.
pub(crate) const TYPE_INDEX_ZERO: u8 = 0x00;

/// Memory limits flags byte: minimum pages only, no maximum.
pub(crate) const MEMORY_FLAGS_MIN_ONLY: u8 = 0x00;

/// A module header (magic plus version).
pub(crate) fn header() -> Vec<u8> {
    let mut out = Vec::with_capacity(8);
    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&VERSION);
    out
}

/// Appends the LEB128 encoding of `value`, preceded by `padding` extra
/// continuation bytes (overlong and beyond-maximum encodings).
pub(crate) fn push_leb128(out: &mut Vec<u8>, value: u64, padding: usize) {
    for _ in 0..padding {
        out.push(0x80);
    }
    let mut rest = value;
    loop {
        let byte = (rest & 0x7f) as u8;
        rest >>= 7;
        if rest == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

/// LEB128 of `value` with `padding` extra continuation bytes.
pub(crate) fn leb128(value: u64, padding: usize) -> Vec<u8> {
    let mut out = Vec::new();
    push_leb128(&mut out, value, padding);
    out
}

/// One section: id byte, declared size LEB (with `padding` continuation
/// bytes) and the payload, which may be shorter than declared.
pub(crate) fn section(id: u8, declared: u64, padding: usize, payload: &[u8]) -> Vec<u8> {
    let mut out = vec![id];
    push_leb128(&mut out, declared, padding);
    out.extend_from_slice(payload);
    out
}

/// A module assembled from `sections` after the header.
pub(crate) fn module_of(sections: &[Vec<u8>]) -> Vec<u8> {
    let mut out = header();
    for section in sections {
        out.extend_from_slice(section);
    }
    out
}
