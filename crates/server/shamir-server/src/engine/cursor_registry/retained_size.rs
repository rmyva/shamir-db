//! Bound on a parsed request the server keeps after answering it.

use std::io::{self, Write};

use serde::Serialize;

/// Most encoded bytes of a cursor's query or of one subscription.
pub(crate) const MAX_RETAINED_QUERY_BYTES: usize = 256 * 1024;

/// Counts down without storing; fails once the limit is passed.
struct Remaining(usize);

impl Write for Remaining {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0 = self
            .0
            .checked_sub(buf.len())
            .ok_or_else(|| io::Error::other("over the limit"))?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Whether `value` encodes into at most `limit` bytes.
pub(crate) fn fits<T: Serialize>(value: &T, limit: usize) -> bool {
    rmp_serde::encode::write_named(&mut Remaining(limit), value).is_ok()
}
