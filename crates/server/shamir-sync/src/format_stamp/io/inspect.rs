//! Read-only classification of the stamp location (design 2.5).

use std::fs;
use std::io::Read;
use std::path::Path;

use crate::format_stamp::codec::{
    decode, HEADER_LEN, MAGIC, MAX_BODY_LEN, STAMP_FILE_NAME, STAMP_LAYOUT_VERSION, STAMP_TMP_NAME,
    TRAILER_LEN,
};
use crate::format_stamp::model::{CorruptKind, FormatStamp, StampError};

/// State of the stamp location, computed without writing anything.
#[derive(Debug, Clone, PartialEq)]
pub enum StampState {
    /// No `format.stamp`; `leftover_tmp` marks an interrupted first write
    /// (the tmp is never read or trusted).
    Absent { leftover_tmp: bool },
    /// The stamp exists but does not decode.
    Corrupt { kind: CorruptKind },
    /// A frame this binary cannot fully read (design 2.5: the epoch comes
    /// from the header; the checksum is not verified).
    NewerLayout { layout: u16, epoch: u64 },
    /// A valid stamp.
    Valid(FormatStamp),
}

/// Classify `<dir>/format.stamp`. An unreadable stamp file is classified
/// corrupt (fail closed: the epoch cannot be determined).
pub fn inspect(dir: &Path) -> StampState {
    let stamp_path = dir.join(STAMP_FILE_NAME);
    let Ok(mut file) = crate::sync::durability::backup::open_plain_snapshot_file(&stamp_path)
    else {
        return match fs::symlink_metadata(&stamp_path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => StampState::Absent {
                leftover_tmp: dir.join(STAMP_TMP_NAME).exists(),
            },
            _ => StampState::Corrupt {
                kind: CorruptKind::ShortFile,
            },
        };
    };
    // No layout-1 frame exceeds this: a larger file is never read whole.
    const MAX_FRAME_LEN: usize = HEADER_LEN + MAX_BODY_LEN + TRAILER_LEN;
    let mut bytes = Vec::new();
    if file
        .by_ref()
        .take(MAX_FRAME_LEN as u64 + 1)
        .read_to_end(&mut bytes)
        .is_err()
    {
        return StampState::Corrupt {
            kind: CorruptKind::ShortFile,
        };
    }
    if bytes.len() > MAX_FRAME_LEN {
        return oversized(&bytes);
    }
    match decode(&bytes, dir) {
        Ok(stamp) => StampState::Valid(stamp),
        Err(StampError::Corrupt { kind, .. }) => StampState::Corrupt { kind },
        Err(StampError::NewerLayout { layout, epoch, .. }) => {
            StampState::NewerLayout { layout, epoch }
        }
        // decode maps every other failure to Corrupt; unreachable.
        Err(_) => StampState::Corrupt {
            kind: CorruptKind::BadBody,
        },
    }
}

/// A file above the layout-1 frame cap: only its header is trusted
/// (design 2.5), a newer layout is still reported as such.
fn oversized(prefix: &[u8]) -> StampState {
    if prefix[0..4] != MAGIC {
        return StampState::Corrupt {
            kind: CorruptKind::BadMagic,
        };
    }
    let layout = u16::from_le_bytes(prefix[4..6].try_into().expect("2 bytes"));
    if layout > STAMP_LAYOUT_VERSION {
        let epoch = u64::from_le_bytes(prefix[6..14].try_into().expect("8 bytes"));
        return StampState::NewerLayout { layout, epoch };
    }
    StampState::Corrupt {
        kind: CorruptKind::BadBody,
    }
}
