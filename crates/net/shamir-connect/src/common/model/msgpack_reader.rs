//! Borrowed strict reader for positional MessagePack received from a peer:
//! no value tree and no copies, so decoding costs no memory per element.

use crate::common::msgpack_extent;

/// Cursor over MessagePack bytes. A read advances only when it succeeds.
#[derive(Debug, Clone, Copy)]
pub struct MsgpackReader<'a> {
    rest: &'a [u8],
}

impl<'a> MsgpackReader<'a> {
    /// Read from the start of `buf`.
    pub fn new(buf: &'a [u8]) -> Self {
        Self { rest: buf }
    }

    /// Element count of the array starting here.
    pub fn array_len(&mut self) -> Option<usize> {
        let (&marker, rest) = self.rest.split_first()?;
        let (len, rest) = match marker {
            0x90..=0x9f => (usize::from(marker & 0x0f), rest),
            0xdc => length(rest, 2)?,
            0xdd => length(rest, 4)?,
            _ => return None,
        };
        self.rest = rest;
        Some(len)
    }

    /// A non-negative integer of any marker width.
    pub fn uint(&mut self) -> Option<u64> {
        let (&marker, rest) = self.rest.split_first()?;
        let (value, rest) = match marker {
            0x00..=0x7f => (u64::from(marker), rest),
            0xcc..=0xcf => big_endian(rest, 1 << (marker - 0xcc))?,
            // A signed marker counts when its value is not negative.
            0xd0..=0xd3 if rest.first().is_some_and(|sign| sign & 0x80 == 0) => {
                big_endian(rest, 1 << (marker - 0xd0))?
            }
            _ => return None,
        };
        self.rest = rest;
        Some(value)
    }

    /// Consume a `nil`, if one is next.
    pub fn nil(&mut self) -> bool {
        match self.rest.split_first() {
            Some((&0xc0, rest)) => {
                self.rest = rest;
                true
            }
            _ => false,
        }
    }

    /// The payload of a `bin`.
    pub fn bin(&mut self) -> Option<&'a [u8]> {
        let (&marker, rest) = self.rest.split_first()?;
        let (len, rest) = match marker {
            0xc4..=0xc6 => length(rest, 1 << (marker - 0xc4))?,
            _ => return None,
        };
        self.payload(len, rest)
    }

    /// The text of a `str` holding valid UTF-8.
    pub fn str(&mut self) -> Option<&'a str> {
        let (&marker, rest) = self.rest.split_first()?;
        let (len, rest) = match marker {
            0xa0..=0xbf => (usize::from(marker & 0x1f), rest),
            0xd9..=0xdb => length(rest, 1 << (marker - 0xd9))?,
            _ => return None,
        };
        let text = std::str::from_utf8(rest.get(..len)?).ok()?;
        self.rest = &rest[len..];
        Some(text)
    }

    /// The bytes of the next complete value, whatever its type.
    pub fn value(&mut self) -> Option<&'a [u8]> {
        let len = msgpack_extent::scan(self.rest)?;
        let (value, rest) = self.rest.split_at(len);
        self.rest = rest;
        Some(value)
    }

    /// Whether a map starts here.
    pub fn is_map(&self) -> bool {
        matches!(self.rest.first(), Some(0x80..=0x8f | 0xde | 0xdf))
    }

    fn payload(&mut self, len: usize, rest: &'a [u8]) -> Option<&'a [u8]> {
        let payload = rest.get(..len)?;
        self.rest = &rest[len..];
        Some(payload)
    }
}

fn big_endian(buf: &[u8], width: usize) -> Option<(u64, &[u8])> {
    let head = buf.get(..width)?;
    let value = head
        .iter()
        .fold(0u64, |n, &byte| (n << 8) | u64::from(byte));
    Some((value, &buf[width..]))
}

fn length(buf: &[u8], width: usize) -> Option<(usize, &[u8])> {
    let (value, rest) = big_endian(buf, width)?;
    Some((usize::try_from(value).ok()?, rest))
}
