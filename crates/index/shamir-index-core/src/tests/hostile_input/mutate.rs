//! Byte-mutation generators: single-byte replacements and prefix
//! truncations at every offset (no stride for prefixes), plus Postcard varint
//! inflation for parsed header count/length fields.

/// Mutation stride above this input length (task brief: stride only
/// if > 512 bytes).
pub const STRIDE_THRESHOLD: usize = 512;
pub const STRIDE: usize = 8;

/// LEB128 for `2` — a one-byte length prefix claiming one element too many.
pub const VARINT_TWO: [u8; 1] = [0x02];

/// LEB128 for `u32::MAX` — the widest count/length prefix a hostile blob can
/// declare.
pub const VARINT_MAX_U32: [u8; 5] = [0xFF, 0xFF, 0xFF, 0xFF, 0x0F];

/// Overwrite the Postcard varint at `offset` with `varint`.
///
/// Hostile input, so the replacement is written by hand: the point is bytes no
/// writer would produce, and every caller asserts a typed refusal.
pub fn overwrite_varint(bytes: &mut [u8], offset: usize, varint: &[u8]) {
    bytes[offset..offset + varint.len()].copy_from_slice(varint);
}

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
            // A replacement equal to the original byte is a no-op: it
            // would run a control case twice under a mutation label.
            // Skip it; the four required values remain represented for
            // every genuinely changed case.
            if input[i] == replacement {
                continue;
            }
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
