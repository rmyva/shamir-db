//! Shared frame builders and oracles for the hostile-input stamp tests.

use sha2::{Digest, Sha256};
use std::ops::Range;
use std::path::Path;

use crate::format_stamp::codec::{decode, encode, HEADER_LEN, MAGIC, MAX_BODY_LEN, TRAILER_LEN};
use crate::format_stamp::model::{CorruptKind, FormatStamp, StampError};
use crate::format_stamp::tests::support::stamp_fixture::{stamp_with_epoch, FIXTURE_UNIX_MS};

/// Synthetic directory name, same convention as `codec_tests`.
pub fn fixture_dir() -> &'static Path {
    Path::new("fixture")
}

pub fn hex_brief(bytes: &[u8]) -> String {
    let cut = bytes.len().min(128);
    format!(
        "len={} hex(<=128)={}",
        bytes.len(),
        hex::encode(&bytes[..cut])
    )
}

/// Byte range of the declared body_len field inside the header, derived from
/// the documented `HEADER_LEN` and `size_of::<u32>()` (codec/header.rs:13-14).
pub const BODY_LEN_RANGE: Range<usize> = (HEADER_LEN - std::mem::size_of::<u32>())..HEADER_LEN;
/// Byte range of the layout_version field: Magic(4) + layout(2).
pub const LAYOUT_RANGE: Range<usize> = MAGIC.len()..MAGIC.len() + std::mem::size_of::<u16>();
/// Byte range of the epoch field: Magic(4) + layout(2), eight bytes wide
/// (codec/header.rs:13).
pub const EPOCH_RANGE: Range<usize> = (MAGIC.len() + std::mem::size_of::<u16>())
    ..(MAGIC.len() + std::mem::size_of::<u16>() + std::mem::size_of::<u64>());

/// Declared body length, parsed from the real header range
/// (codec/header.rs:13: Magic(4) + layout(2) + epoch(8) + body_len(4)).
pub fn declared_body_len(frame: &[u8]) -> u32 {
    let field = frame
        .get(BODY_LEN_RANGE.clone())
        .and_then(|bytes| <[u8; 4]>::try_from(bytes).ok())
        .unwrap_or_else(|| panic!("header body_len is 4 bytes; input {}", hex_brief(frame)));
    u32::from_le_bytes(field)
}

/// Frame lengths generated here must fit `u32` exactly; no `as u32` casts.
pub fn u32_len(len: usize) -> u32 {
    u32::try_from(len).expect("generated frame length must fit u32")
}

/// Frame laid out exactly like `codec::encode` (header.rs:13-18), with the
/// header fields supplied by the caller and a valid digest.
pub fn frame_with(body: &[u8], layout: u16, epoch: u64, declared: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_LEN + body.len() + TRAILER_LEN);
    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&layout.to_le_bytes());
    out.extend_from_slice(&epoch.to_le_bytes());
    out.extend_from_slice(&declared.to_le_bytes());
    out.extend_from_slice(body);
    let digest = Sha256::digest(&out);
    out.extend_from_slice(&digest);
    out
}

/// Recompute the digest after a caller-supplied header edit.
pub fn reseal(mut frame: Vec<u8>) -> Vec<u8> {
    let body_end = frame.len() - TRAILER_LEN;
    let digest = Sha256::digest(&frame[..body_end]);
    frame[body_end..].copy_from_slice(&digest);
    frame
}

/// Real stamp JSON body produced by this crate's own model.
pub fn stamp_body(epoch: u64) -> Vec<u8> {
    serde_json::to_vec(&stamp_with_epoch(epoch)).expect("serialize fixture stamp")
}

/// Producer-derived JSON body pushed above `MAX_BODY_LEN`: a real
/// large-but-within-cap `FormatStamp` is encoded with `codec::encode`, its
/// declared body is extracted from the real header, and the repeated
/// `version` string inside that producer body is lengthened in place. The
/// JSON stays valid, the large string value remains the only oversized
/// field, and no hand-typed body is involved.
pub fn oversized_valid_stamp_body(epoch: u64) -> Vec<u8> {
    // Keeps the producer body inside `codec::encode`'s own MAX_BODY_LEN cap.
    // `with_epoch` places the version in both `created_by` and
    // `last_opened_by`, so the run appears twice in the encoded JSON; halving
    // leaves ample slack for the remaining small fields.
    const VERSION_LEN: usize = (MAX_BODY_LEN - 512) / 2;
    let stamp = FormatStamp::with_epoch(epoch, "P".repeat(VERSION_LEN), FIXTURE_UNIX_MS);
    let frame = encode(&stamp).expect("encode large-version seed");
    let declared = declared_body_len(&frame);
    let end = HEADER_LEN + usize::try_from(u64::from(declared)).expect("declared fits usize");
    let json = String::from_utf8(frame[HEADER_LEN..end].to_vec())
        .expect("producer body of an accepted stamp is utf8");
    let run = "P".repeat(VERSION_LEN);
    // Insertion point located from the encoded model body itself: inside the
    // repeated version string, a few bytes past its opening quote.
    let insert_at = json
        .find(&run)
        .expect("encoded model body carries the repeated version string")
        + 8;
    let mut body = json.into_bytes();
    let wanted = (MAX_BODY_LEN + 64).saturating_sub(body.len());
    body.splice(insert_at..insert_at, b"P".repeat(wanted));
    assert!(body.len() > MAX_BODY_LEN, "pad target below MAX_BODY_LEN");
    body
}

pub fn expect_corrupt(frame: &[u8], want: CorruptKind, label: &str) {
    match decode(frame, fixture_dir()) {
        Err(StampError::Corrupt { kind, .. }) => assert_eq!(
            kind,
            want,
            "case {label}: want Corrupt({want}), got Corrupt({kind}); input {}",
            hex_brief(frame)
        ),
        Err(other) => panic!(
            "case {label}: want Corrupt({want}), got {other:?}; input {}",
            hex_brief(frame)
        ),
        Ok(stamp) => panic!(
            "case {label}: want Corrupt({want}), got Ok({stamp:?}); input {}",
            hex_brief(frame)
        ),
    }
}
