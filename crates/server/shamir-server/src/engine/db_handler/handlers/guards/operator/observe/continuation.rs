//! The opaque text of a continuation: a version byte, the kind of the source,
//! numbers of the source and a checksum, in base64. It holds no name, no path
//! and no content; the filters are not in it either.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use shamir_connect::common::crypto::sha256;
use shamir_server_security::ops::{AuditContinuation, FileContinuation, LogCursor};

/// Raised with every change of the layout; other versions are refused.
const VERSION: u8 = 1;
const RING: u8 = b'r';
const FILE: u8 = b'f';
const AUDIT: u8 = b'a';
/// Enough to notice damage. It is no protection against a forger, and there is
/// nothing to protect: the sources check every number.
const CHECKSUM_BYTES: usize = 4;
/// Longer than the longest text of this version.
const MAX_TEXT: usize = 128;

/// Where the next page of one source goes on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Continuation {
    Ring(LogCursor),
    File(FileContinuation),
    Audit(AuditContinuation),
}

impl Continuation {
    pub(super) fn encode(&self) -> String {
        let (kind, numbers) = match self {
            Self::Ring(at) => (RING, vec![at.ring_id, at.seq]),
            Self::File(at) => (FILE, vec![at.offset, at.file_id[0], at.file_id[1]]),
            Self::Audit(at) => {
                let present = [
                    at.archive.is_some(),
                    at.file_id.is_some(),
                    at.newest_archive.is_some(),
                ];
                let flags: u64 = (0..)
                    .zip(present)
                    .map(|(bit, set)| u64::from(set) << bit)
                    .sum();
                let file_id = at.file_id.unwrap_or_default();
                let numbers = vec![
                    flags,
                    at.archive.unwrap_or_default(),
                    file_id[0],
                    file_id[1],
                    at.offset,
                    at.discard_end,
                    at.newest_archive.unwrap_or_default(),
                ];
                (AUDIT, numbers)
            }
        };
        let mut bytes = vec![VERSION, kind];
        bytes.extend(numbers.into_iter().flat_map(u64::to_be_bytes));
        let checksum = sha256(&bytes);
        bytes.extend_from_slice(&checksum[..CHECKSUM_BYTES]);
        URL_SAFE_NO_PAD.encode(bytes)
    }

    /// `None` for every text that this version would not have written: of
    /// another version, damaged or made up.
    pub(super) fn decode(text: &str) -> Option<Self> {
        if text.len() > MAX_TEXT {
            return None;
        }
        let bytes = URL_SAFE_NO_PAD.decode(text).ok()?;
        let body = bytes.get(..bytes.len().checked_sub(CHECKSUM_BYTES)?)?;
        let (&[_, kind], numbers) = body.split_first_chunk()?;
        let (numbers, _) = numbers.as_chunks::<8>();
        let numbers: Vec<u64> = numbers.iter().map(|n| u64::from_be_bytes(*n)).collect();
        let found = match (kind, numbers.as_slice()) {
            (RING, &[ring_id, seq]) => Self::Ring(LogCursor { ring_id, seq }),
            (FILE, &[offset, device, file]) => Self::File(FileContinuation {
                offset,
                file_id: [device, file],
            }),
            (AUDIT, &[flags, archive, device, file, offset, discard_end, newest]) => {
                let present = |bit: u32| flags & (1 << bit) != 0;
                Self::Audit(AuditContinuation {
                    archive: present(0).then_some(archive),
                    file_id: present(1).then_some([device, file]),
                    offset,
                    discard_end,
                    newest_archive: present(2).then_some(newest),
                })
            }
            _ => return None,
        };
        (found.encode() == text).then_some(found)
    }
}

#[cfg(test)]
#[path = "../../../../tests/misc/node/observe/unit/continuation_tests.rs"]
mod continuation_tests;
