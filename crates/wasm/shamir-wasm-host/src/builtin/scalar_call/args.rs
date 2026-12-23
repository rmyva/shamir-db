//! Strict reader of the argument array: scalars only, the declared count and
//! kinds, no trailing bytes. Nothing is allocated from a declared length
//! before the bytes behind it are present.

use shamir_types::types::value::QueryValue;

use super::allowlist::{ScalarKind, MAX_ITEMS};

/// Decodes the MessagePack argument array; the error is a stable code. With
/// `variadic` the last of `params` may repeat.
pub(crate) fn decode_args(
    bytes: &[u8],
    params: &[ScalarKind],
    variadic: bool,
) -> Result<Vec<QueryValue>, &'static str> {
    let mut reader = Reader { rest: bytes };
    let count = reader.array_len()?;
    let fixed = params.len() as u64;
    if count < fixed || (!variadic && count != fixed) {
        return Err("arity");
    }
    if count > MAX_ITEMS {
        return Err("out_of_range");
    }
    // every value takes at least one byte
    if count > reader.rest.len() as u64 {
        return Err("decode_failed");
    }
    let mut args = Vec::with_capacity(count as usize);
    // whether the first `Num` argument is a float
    let mut float_numbers = None;
    for position in 0..count as usize {
        let kind = params
            .get(position)
            .or_else(|| params.last())
            .ok_or("arity")?;
        let value = reader.value(*kind)?;
        if *kind == ScalarKind::Num {
            let float = matches!(value, QueryValue::F64(_));
            if *float_numbers.get_or_insert(float) != float {
                return Err("type_mismatch");
            }
        }
        args.push(value);
    }
    if !reader.rest.is_empty() {
        return Err("decode_failed");
    }
    Ok(args)
}

struct Reader<'a> {
    rest: &'a [u8],
}

impl<'a> Reader<'a> {
    fn take(&mut self, count: u64) -> Result<&'a [u8], &'static str> {
        let count = usize::try_from(count).map_err(|_| "decode_failed")?;
        if count > self.rest.len() {
            return Err("decode_failed");
        }
        let (head, tail) = self.rest.split_at(count);
        self.rest = tail;
        Ok(head)
    }

    /// Big-endian unsigned integer of `width` bytes (at most 8).
    fn uint(&mut self, width: u64) -> Result<u64, &'static str> {
        Ok(self
            .take(width)?
            .iter()
            .fold(0, |value, byte| (value << 8) | u64::from(*byte)))
    }

    fn marker(&mut self) -> Result<u8, &'static str> {
        self.take(1)?.first().copied().ok_or("decode_failed")
    }

    fn array_len(&mut self) -> Result<u64, &'static str> {
        match self.marker()? {
            marker @ 0x90..=0x9f => Ok(u64::from(marker & 0x0f)),
            0xdc => self.uint(2),
            0xdd => self.uint(4),
            _ => Err("decode_failed"),
        }
    }

    fn value(&mut self, kind: ScalarKind) -> Result<QueryValue, &'static str> {
        let marker = self.marker()?;
        if marker == 0xc0 {
            return Err("null_argument");
        }
        match kind {
            ScalarKind::Str => self.string(marker),
            ScalarKind::Int => self.integer(marker),
            ScalarKind::Bool => match marker {
                0xc2 => Ok(QueryValue::Bool(false)),
                0xc3 => Ok(QueryValue::Bool(true)),
                _ => Err("type_mismatch"),
            },
            ScalarKind::StrList => Err("type_mismatch"),
            ScalarKind::Float => self.float(marker),
            ScalarKind::Num if marker == 0xcb => self.float(marker),
            ScalarKind::Num => self.integer(marker),
        }
    }

    /// A finite float64, the only float form the guest writes.
    fn float(&mut self, marker: u8) -> Result<QueryValue, &'static str> {
        if marker != 0xcb {
            return Err("type_mismatch");
        }
        let value = f64::from_bits(self.uint(8)?);
        if !value.is_finite() {
            return Err("out_of_range");
        }
        Ok(QueryValue::F64(value))
    }

    fn string(&mut self, marker: u8) -> Result<QueryValue, &'static str> {
        let length = match marker {
            0xa0..=0xbf => u64::from(marker & 0x1f),
            0xd9 => self.uint(1)?,
            0xda => self.uint(2)?,
            0xdb => self.uint(4)?,
            _ => return Err("type_mismatch"),
        };
        let text = std::str::from_utf8(self.take(length)?).map_err(|_| "decode_failed")?;
        Ok(QueryValue::Str(text.to_owned()))
    }

    fn integer(&mut self, marker: u8) -> Result<QueryValue, &'static str> {
        let value = match marker {
            0x00..=0x7f => i64::from(marker),
            0xe0..=0xff => i64::from(marker as i8),
            0xcc..=0xcf => {
                let width = 1u64 << (marker - 0xcc);
                i64::try_from(self.uint(width)?).map_err(|_| "out_of_range")?
            }
            0xd0 => i64::from(self.uint(1)? as u8 as i8),
            0xd1 => i64::from(self.uint(2)? as u16 as i16),
            0xd2 => i64::from(self.uint(4)? as u32 as i32),
            0xd3 => self.uint(8)? as i64,
            _ => return Err("type_mismatch"),
        };
        Ok(QueryValue::Int(value))
    }
}
