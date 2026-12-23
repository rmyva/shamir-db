//! Per-key durable codec for `shamir-index`'s persisted record families.
//!
//! Every family this crate persists into `info_store` under a `RecordId::system`
//! key is framed as
//!
//! ```text
//!   [magic "SDBI": 4][family: 1][format version: 1][postcard payload]
//! ```
//!
//! Dispatch is by this external header alone — never "try the new codec, then
//! the old one". The four-byte magic (not a low version byte) is what makes an
//! old `bincode` payload unambiguous: the design's `0x81` lesson
//! (`docs/dev-artifacts/design/bincode-to-postcard.md` §1.2/§3) is that a
//! one-byte version can collide with the leading byte of an unversioned blob,
//! while a four-byte ASCII magic cannot.
//!
//! The previous shape of these keys was a bare `bincode` `Vec`/struct payload.
//! Those bytes are REFUSED with a typed [`shamir_storage::error::DbError::Codec`]
//! ("unsupported old format, export and import") instead of being decoded: the
//! project is alpha and has no in-place upgrade path, so a stale file must fail
//! closed rather than be mis-decoded (`bincode-to-postcard.md` §3.1).
//!
//! `max_bytes` is the caller's decode budget and is enforced BEFORE any
//! decoding (see [`open`]); a family that grows its own budget keeps it there.

use bytes::Bytes;
use serde::{de::DeserializeOwned, Serialize};
use shamir_storage::error::{DbError, DbResult};
use shamir_types::codecs::basic::postcard;

/// Leading magic shared by every family framed by this module.
pub(crate) const FAMILY_MAGIC: [u8; 4] = *b"SDBI";

/// Format version of the framing this build writes and reads.
pub(crate) const FAMILY_FORMAT_VERSION: u8 = 1;

/// Bytes of framing before the postcard payload: magic + family + version.
pub(crate) const FAMILY_HEADER_BYTES: usize = FAMILY_MAGIC.len() + 2;

/// `system:indexes` and `system:indexes_unique` (`IndexInfo`, definitions as a
/// `BTreeMap<u64, IndexDefinition>`). Both keys carry the same payload type, so
/// they share one family tag.
pub(crate) const FAMILY_INDEX_INFO: u8 = 0x01;

/// `system:idx_drop` and `system:uidx_drop` (`Vec<(u64, Option<String>)>`).
pub(crate) const FAMILY_HASH_DROP: u8 = 0x02;

/// `system:idx_ren` and `system:uidx_ren` (`Vec<HashRenameTombstone>`).
pub(crate) const FAMILY_HASH_RENAME: u8 = 0x03;

/// `system:sorted_indexes` (`Vec<SortedIndexDefinition>`).
pub(crate) const FAMILY_SORTED_DEFS: u8 = 0x04;

/// `system:sidx_drop` (`Vec<u64>`).
pub(crate) const FAMILY_SORTED_DROP: u8 = 0x05;

/// `system:sidx_ren` (`Vec<(u64, u64)>`).
pub(crate) const FAMILY_SORTED_RENAME: u8 = 0x06;

/// Decode budget for the index-definition families (`system:indexes`,
/// `system:indexes_unique`, `system:sorted_indexes`). A table's whole
/// definition set is bounded by its DDL history; 4 MiB is ~10^4 definitions
/// with composite paths, far above any reachable catalog, and it bounds the
/// decode of a corrupt or hostile blob before a single byte is parsed.
pub(crate) const MAX_INDEX_METADATA_BYTES: usize = 4 * 1024 * 1024;

/// Decode budget for the tombstone lists (`system:idx_drop`, `system:uidx_drop`,
/// `system:idx_ren`, `system:uidx_ren`, `system:sidx_drop`, `system:sidx_ren`).
/// One entry per in-flight DDL op; 1 MiB holds tens of thousands of them.
pub(crate) const MAX_TOMBSTONE_BYTES: usize = 1024 * 1024;

/// Frames `value` as `family`'s durable bytes.
pub(crate) fn seal<T: Serialize>(family: u8, value: &T) -> DbResult<Bytes> {
    let payload = postcard::to_bytes(value)
        .map_err(|e| DbError::Codec(format!("{e} (family {family:#04x} encode)")))?;
    let mut framed = Vec::with_capacity(FAMILY_HEADER_BYTES + payload.len());
    framed.extend_from_slice(&FAMILY_MAGIC);
    framed.push(family);
    framed.push(FAMILY_FORMAT_VERSION);
    framed.extend_from_slice(&payload);
    Ok(Bytes::from(framed))
}

/// Decodes `bytes` as `family`'s durable bytes.
///
/// `key` names the store key in every refusal so the failing record is
/// identifiable from the error alone.
///
/// Refused, in this order:
///
/// 1. input longer than `max_bytes` — before any decoding;
/// 2. input without this module's magic, or shorter than the header — an old
///    (`bincode`-era) or foreign record;
/// 3. a family tag that is not `family` — the value belongs to another key;
/// 4. an unknown format version;
/// 5. a truncated, mistyped or trailing-byte payload (see
///    [`postcard::from_bytes`]).
pub(crate) fn open<T: DeserializeOwned>(
    family: u8,
    key: &str,
    bytes: &[u8],
    max_bytes: usize,
) -> DbResult<T> {
    if bytes.len() > max_bytes {
        return Err(DbError::Codec(format!(
            "{key}: stored value of {} bytes exceeds the {max_bytes}-byte decode cap; \
             nothing was decoded",
            bytes.len()
        )));
    }
    if bytes.len() < FAMILY_HEADER_BYTES || !bytes.starts_with(&FAMILY_MAGIC) {
        return Err(DbError::Codec(format!(
            "{key}: unsupported old format ({} bytes, leading {}); this build reads only the \
             postcard layout {} v{FAMILY_FORMAT_VERSION} — export the data with the previous \
             release and re-import it, alpha has no in-place upgrade",
            bytes.len(),
            hex_head(bytes),
            std::str::from_utf8(&FAMILY_MAGIC).unwrap_or("?"),
        )));
    }
    let tag = bytes[FAMILY_MAGIC.len()];
    if tag != family {
        return Err(DbError::Codec(format!(
            "{key}: unsupported old format — record family {tag:#04x} is not the \
             {family:#04x} family this key holds; export the data with the previous release \
             and re-import it"
        )));
    }
    let version = bytes[FAMILY_MAGIC.len() + 1];
    if version != FAMILY_FORMAT_VERSION {
        return Err(DbError::Codec(format!(
            "{key}: unsupported format version {version:#04x} (this build reads \
             {FAMILY_FORMAT_VERSION:#04x}); export the data with the previous release and \
             re-import it"
        )));
    }
    postcard::from_bytes::<T>(&bytes[FAMILY_HEADER_BYTES..], max_bytes)
        .map_err(|e| DbError::Codec(format!("{key}: {e}")))
}

/// First 128 input bytes as lowercase hex, for bounded refusal diagnostics.
fn hex_head(bytes: &[u8]) -> String {
    let end = bytes.len().min(128);
    let mut out = String::with_capacity(end * 2);
    for byte in &bytes[..end] {
        out.push_str(&format!("{byte:02x}"));
    }
    if bytes.len() > end {
        out.push_str("...");
    }
    out
}
