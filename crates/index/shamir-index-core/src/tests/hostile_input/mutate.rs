//! Byte-mutation generators: single-byte replacements and prefix
//! truncations at every offset (no stride for prefixes), plus little-endian u64 inflation for parsed
//! header count/length fields.

/// Mutation stride above this input length (task brief: stride only
/// if > 512 bytes).
pub const STRIDE_THRESHOLD: usize = 512;
pub const STRIDE: usize = 8;

/// Calls `f` for every single-byte replacement at every offset. The
/// >512-byte stride applies only to replacement matrices, never prefixes;
/// > `f` receives the offset, replacement byte and mutated copy.
pub fn for_each_replacement(input: &[u8], mut f: impl FnMut(usize, u8, Vec<u8>)) {
    let step = if input.len() > STRIDE_THRESHOLD {
        STRIDE
    } else {
        1
    };
    let mut i = 0;
    while i < input.len() {
        for replacement in [0x00u8, 0xFF, 0x7F, 0x80] {
            let mut mutated = input.to_vec();
            mutated[i] = replacement;
            f(i, replacement, mutated);
        }
        i += step;
    }
}

/// Calls `f` for every prefix truncation of `input`: `f` receives the
/// kept length, the truncated copy (so each offset is both a prefix
/// kept and, viewed from the end, a suffix dropped).
pub fn for_each_prefix(input: &[u8], mut f: impl FnMut(usize, Vec<u8>)) {
    for i in 0..input.len() {
        f(i, input[..i].to_vec());
    }
}

/// Overwrites the 8-byte little-endian u64 at `offset` with `value`.
pub fn inflate_u64_le(bytes: &mut [u8], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

/// Overwrites the 4-byte little-endian u32 at `offset` with `value`.
pub fn inflate_u32_le(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

/// Highest top-level bincode count permitted in the blind mutation cases.
/// Inputs exceeding this bound are logged as unrun because a large Vec
/// preallocation may abort the process before a decoder can refuse them.
pub const MAX_BLIND_BINCODE_COUNT: u64 = 1 << 8;

/// True when the 8-byte LE count at `offset` exceeds
/// [`MAX_BLIND_BINCODE_COUNT`] (or the window is partially out of
/// range, i.e. the blob is shorter than the field).
pub fn blind_unsafe_bincode_count(blob: &[u8], offset: usize) -> bool {
    blob.len() < offset + 8
        || u64::from_le_bytes(blob[offset..offset + 8].try_into().unwrap())
            > MAX_BLIND_BINCODE_COUNT
}

/// Clamps the MessagePack markers whose length field would make
/// `rmp_serde` attempt a real multi-megabyte allocation before
/// hitting the (short) end of the blob: str32/bin32/array32/map32 and
/// their 16-bit siblings. The blob stays deterministic; this only
/// removes the uncatchable-abort band from blind random inputs.
pub fn clamp_msgpack_length_markers(blob: &mut [u8]) {
    for byte in blob.iter_mut() {
        *byte = match *byte {
            0xc4 | 0xc5 => *byte,
            0xc6 => 0x00, // bin32
            0xda => 0xa1, // str16 -> fixstr1
            0xdb => 0xa1, // str32
            0xdc => 0x90, // array16 -> fixarray0
            0xdd => 0x90, // array32
            0xde => 0x80, // map16 -> fixmap0
            0xdf => 0x80, // map32
            other => other,
        };
    }
}
