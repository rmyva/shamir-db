//! A cursor over MessagePack. Nothing is allocated by a length the bytes
//! declare, and a value is passed over without recursion.

use std::borrow::Cow;

use crate::json::Place;
use crate::NamedError;

/// One value, or the head of a container whose elements follow.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Token<'b> {
    Nil,
    Bool(bool),
    /// An integer with an unsigned marker, the only form of a number of the wire.
    Uint(u64),
    /// An integer with a signed marker.
    Int(i64),
    Float(f64),
    Str(&'b str),
    Bin(&'b [u8]),
    Array(usize),
    Map(usize),
    Ext(i8, &'b [u8]),
}

impl Token<'_> {
    /// What a refusal calls this value.
    pub(crate) fn kind(&self) -> &'static str {
        match self {
            Token::Nil => "nil",
            Token::Bool(_) => "a boolean",
            Token::Uint(_) | Token::Int(_) => "an integer",
            Token::Float(_) => "a float",
            Token::Str(_) => "a text",
            Token::Bin(_) => "bytes",
            Token::Array(_) => "an array",
            Token::Map(_) => "a map",
            Token::Ext(..) => "an extension",
        }
    }
}

const NIL: u8 = 0xc0;

/// A position in the bytes. A copy reads the same values again.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Reader<'b> {
    bytes: &'b [u8],
    at: usize,
}

impl<'b> Reader<'b> {
    pub(crate) fn new(bytes: &'b [u8]) -> Self {
        Self { bytes, at: 0 }
    }

    pub(crate) fn token(&mut self, at: &Place<'_>) -> Result<Token<'b>, NamedError> {
        let marker = self.peek().ok_or_else(|| cut_off(at))?;
        self.at += 1;
        // The last bits of a marker give the width of what follows: 1, 2, 4, 8.
        let width = |first: u8| 1_usize << (marker - first);
        Ok(match marker {
            0x00..=0x7f => Token::Uint(marker.into()),
            0x80..=0x8f => self.map((marker & 0x0f).into(), at)?,
            0x90..=0x9f => self.array((marker & 0x0f).into(), at)?,
            0xa0..=0xbf => self.str((marker & 0x1f).into(), at)?,
            NIL => Token::Nil,
            0xc1 => return Err(at.refuse("the reply has a byte MessagePack does not use")),
            0xc2 => Token::Bool(false),
            0xc3 => Token::Bool(true),
            0xc4..=0xc6 => {
                let len = self.big_endian(width(0xc4), at)?;
                Token::Bin(self.take(len, at)?)
            }
            0xc7..=0xc9 => {
                let len = self.big_endian(width(0xc7), at)?;
                self.extension(len, at)?
            }
            0xca => {
                let bits = self.big_endian(4, at)? as u32;
                Token::Float(f32::from_bits(bits).into())
            }
            0xcb => Token::Float(f64::from_bits(self.big_endian(8, at)?)),
            0xcc..=0xcf => Token::Uint(self.big_endian(width(0xcc), at)?),
            0xd0 => Token::Int((self.big_endian(1, at)? as i8).into()),
            0xd1 => Token::Int((self.big_endian(2, at)? as i16).into()),
            0xd2 => Token::Int((self.big_endian(4, at)? as i32).into()),
            0xd3 => Token::Int(self.big_endian(8, at)? as i64),
            0xd4..=0xd8 => self.extension(1 << (marker - 0xd4), at)?,
            0xd9..=0xdb => {
                let len = self.big_endian(width(0xd9), at)?;
                self.str(len, at)?
            }
            0xdc | 0xdd => {
                let len = self.big_endian(2 * width(0xdc), at)?;
                self.array(len, at)?
            }
            0xde | 0xdf => {
                let len = self.big_endian(2 * width(0xde), at)?;
                self.map(len, at)?
            }
            0xe0..=0xff => Token::Int((marker as i8).into()),
        })
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.at).copied()
    }

    fn take(&mut self, len: u64, at: &Place<'_>) -> Result<&'b [u8], NamedError> {
        let end = usize::try_from(len)
            .ok()
            .and_then(|len| self.at.checked_add(len));
        let taken = end.and_then(|end| self.bytes.get(self.at..end));
        let taken = taken.ok_or_else(|| cut_off(at))?;
        self.at += taken.len();
        Ok(taken)
    }

    fn big_endian(&mut self, width: usize, at: &Place<'_>) -> Result<u64, NamedError> {
        let bytes = self.take(width as u64, at)?;
        Ok(bytes
            .iter()
            .fold(0, |value, byte| value << 8 | u64::from(*byte)))
    }

    fn str(&mut self, len: u64, at: &Place<'_>) -> Result<Token<'b>, NamedError> {
        std::str::from_utf8(self.take(len, at)?)
            .map(Token::Str)
            .map_err(|_| at.refuse("the reply has a text that is not UTF-8"))
    }

    fn extension(&mut self, len: u64, at: &Place<'_>) -> Result<Token<'b>, NamedError> {
        let tag = self.big_endian(1, at)? as i8;
        Ok(Token::Ext(tag, self.take(len, at)?))
    }

    fn array(&self, len: u64, at: &Place<'_>) -> Result<Token<'b>, NamedError> {
        self.elements(len, 1, at).map(Token::Array)
    }

    fn map(&self, len: u64, at: &Place<'_>) -> Result<Token<'b>, NamedError> {
        self.elements(len, 2, at).map(Token::Map)
    }

    /// A declared number of elements, each of at least `least` bytes.
    fn elements(&self, len: u64, least: usize, at: &Place<'_>) -> Result<usize, NamedError> {
        let left = self.bytes.len() - self.at;
        usize::try_from(len)
            .ok()
            .filter(|len| *len <= left / least)
            .ok_or_else(|| cut_off(at))
    }

    /// Pass over one value with everything in it.
    pub(crate) fn skip(&mut self, at: &Place<'_>) -> Result<(), NamedError> {
        // Each step takes a byte at least, and no container declares more
        // elements than there are bytes: the sum stays far from the bound.
        let mut left = 1_usize;
        while left > 0 {
            left -= 1;
            left += match self.token(at)? {
                Token::Array(len) => len,
                Token::Map(len) => 2 * len,
                _ => 0,
            };
            if left > self.bytes.len() {
                return Err(cut_off(at));
            }
        }
        Ok(())
    }

    /// The bytes of the next value, which stays where it is.
    pub(crate) fn raw(&self, at: &Place<'_>) -> Result<&'b [u8], NamedError> {
        let mut end = *self;
        end.skip(at)?;
        Ok(&self.bytes[self.at..end.at])
    }

    /// The end of the bytes.
    pub(crate) fn finish(&self, at: &Place<'_>) -> Result<(), NamedError> {
        match self.peek() {
            None => Ok(()),
            Some(_) => Err(at.refuse("bytes follow the end of the value")),
        }
    }

    pub(crate) fn at_nil(&self) -> bool {
        self.peek() == Some(NIL)
    }

    /// Whether the next value is this one byte, such as `false` or an empty list.
    pub(crate) fn at_byte(&self, byte: u8) -> bool {
        self.peek() == Some(byte)
    }

    pub(crate) fn nil(&mut self, at: &Place<'_>) -> Result<(), NamedError> {
        match self.token(at)? {
            Token::Nil => Ok(()),
            other => Err(unexpected("nil", &other, at)),
        }
    }

    pub(crate) fn boolean(&mut self, at: &Place<'_>) -> Result<bool, NamedError> {
        match self.token(at)? {
            Token::Bool(value) => Ok(value),
            other => Err(unexpected("a boolean", &other, at)),
        }
    }

    /// A number of the wire: a member, a variant, a slot or a field.
    pub(crate) fn number(&mut self, at: &Place<'_>) -> Result<u64, NamedError> {
        match self.token(at)? {
            Token::Uint(value) => Ok(value),
            other => Err(unexpected("an unsigned number", &other, at)),
        }
    }

    /// An unsigned integer as a value, whatever its marker.
    pub(crate) fn unsigned(&mut self, at: &Place<'_>) -> Result<u64, NamedError> {
        let token = self.token(at)?;
        match token {
            Token::Uint(value) => Some(value),
            Token::Int(value) => u64::try_from(value).ok(),
            _ => None,
        }
        .ok_or_else(|| unexpected("an unsigned integer", &token, at))
    }

    pub(crate) fn signed(&mut self, at: &Place<'_>) -> Result<i64, NamedError> {
        let token = self.token(at)?;
        match token {
            Token::Int(value) => Some(value),
            Token::Uint(value) => i64::try_from(value).ok(),
            _ => None,
        }
        .ok_or_else(|| unexpected("an integer of 64 bits", &token, at))
    }

    pub(crate) fn float(&mut self, at: &Place<'_>) -> Result<f64, NamedError> {
        match self.token(at)? {
            Token::Float(value) => Ok(value),
            other => Err(unexpected("a float", &other, at)),
        }
    }

    pub(crate) fn text(&mut self, at: &Place<'_>) -> Result<&'b str, NamedError> {
        match self.token(at)? {
            Token::Str(value) => Ok(value),
            other => Err(unexpected("a text", &other, at)),
        }
    }

    pub(crate) fn bin(&mut self, at: &Place<'_>) -> Result<&'b [u8], NamedError> {
        match self.token(at)? {
            Token::Bin(value) => Ok(value),
            other => Err(unexpected("bytes", &other, at)),
        }
    }

    /// The storage key of a field: the fewest of 1, 2, 4 or 8 bytes,
    /// little-endian.
    pub(crate) fn field_key(&mut self, at: &Place<'_>) -> Result<u64, NamedError> {
        let key = self.bin(at)?;
        let id = key
            .iter()
            .rev()
            .fold(0, |id: u64, byte| id << 8 | u64::from(*byte));
        let width = match id {
            0..=0xff => 1,
            0x100..=0xffff => 2,
            0x1_0000..=0xffff_ffff => 4,
            _ => 8,
        };
        if key.len() == width {
            Ok(id)
        } else {
            Err(at.refuse("the reply has bytes that are no key of a field"))
        }
    }

    /// Bytes where the codec writes BIN or an array of numbers.
    pub(crate) fn bytes(&mut self, at: &Place<'_>) -> Result<Cow<'b, [u8]>, NamedError> {
        let count = match self.token(at)? {
            Token::Bin(bytes) => return Ok(Cow::Borrowed(bytes)),
            Token::Array(count) => count,
            other => return Err(unexpected("bytes", &other, at)),
        };
        let bytes = (0..count).map(|_| {
            let byte = self.number(at)?;
            u8::try_from(byte).map_err(|_| at.refuse("the reply has a byte above 255"))
        });
        let bytes: Vec<u8> = bytes.collect::<Result<_, _>>()?;
        Ok(Cow::Owned(bytes))
    }

    pub(crate) fn array_len(&mut self, at: &Place<'_>) -> Result<usize, NamedError> {
        match self.token(at)? {
            Token::Array(len) => Ok(len),
            other => Err(unexpected("an array", &other, at)),
        }
    }

    pub(crate) fn map_len(&mut self, at: &Place<'_>) -> Result<usize, NamedError> {
        match self.token(at)? {
            Token::Map(len) => Ok(len),
            other => Err(unexpected("a map", &other, at)),
        }
    }
}

fn cut_off(at: &Place<'_>) -> NamedError {
    at.refuse("the reply ends inside of a value")
}

pub(super) fn unexpected(what: &str, found: &Token<'_>, at: &Place<'_>) -> NamedError {
    at.refuse(format!(
        "the reply has {} where {what} belongs",
        found.kind()
    ))
}
