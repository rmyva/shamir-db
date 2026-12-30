//! The entries of a map keyed by numbers.

use shamir_collections::TFxSet;

use super::Reader;
use crate::json::Place;
use crate::NamedError;

/// Numbers that were read already: none may come twice.
#[derive(Debug, Default)]
pub(in crate::reply) struct Seen {
    /// The numbers below 128, which almost all are.
    low: u128,
    high: TFxSet<u64>,
}

impl Seen {
    pub(in crate::reply) fn insert(
        &mut self,
        number: u64,
        at: &Place<'_>,
    ) -> Result<(), NamedError> {
        let fresh = if number < 128 {
            let bit = 1 << number;
            let fresh = self.low & bit == 0;
            self.low |= bit;
            fresh
        } else {
            self.high.insert(number)
        };
        if fresh {
            Ok(())
        } else {
            Err(at.refuse(format!("the reply has the number {number} twice")))
        }
    }

    pub(in crate::reply) fn contains(&self, number: u64) -> bool {
        if number < 128 {
            self.low & (1 << number) != 0
        } else {
            self.high.contains(&number)
        }
    }
}

/// The members of a struct on the wire. A member this version does not know is
/// passed over by the caller: a reply may gain some within one version of the
/// query language. One that comes twice is refused, known or not.
#[derive(Debug)]
pub(in crate::reply) struct Entries {
    left: usize,
    seen: Seen,
}

impl Entries {
    pub(in crate::reply) fn open(
        reader: &mut Reader<'_>,
        at: &Place<'_>,
    ) -> Result<Self, NamedError> {
        Ok(Self {
            left: reader.map_len(at)?,
            seen: Seen::default(),
        })
    }

    /// The number of the next member; its value stands at the reader.
    pub(in crate::reply) fn next(
        &mut self,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
    ) -> Result<Option<u64>, NamedError> {
        if self.left == 0 {
            return Ok(None);
        }
        self.left -= 1;
        let number = reader.number(at)?;
        self.seen.insert(number, at)?;
        Ok(Some(number))
    }

    /// The next member has to be this one.
    pub(in crate::reply) fn expect(
        &mut self,
        number: u64,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
    ) -> Result<(), NamedError> {
        if self.next(reader, at)? == Some(number) {
            Ok(())
        } else {
            Err(at.refuse(format!("the member {number} is missing in this place")))
        }
    }

    /// Pass over what is left.
    pub(in crate::reply) fn skip_rest(
        &mut self,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
    ) -> Result<(), NamedError> {
        while self.next(reader, at)?.is_some() {
            reader.skip(at)?;
        }
        Ok(())
    }

    pub(in crate::reply) fn seen(&self, number: u64) -> bool {
        self.seen.contains(number)
    }
}

/// The value of one member of the struct at the reader, which stays where it
/// is; `None` when it is left out or nil.
pub(in crate::reply) fn member<'b>(
    mut reader: Reader<'b>,
    number: u64,
    at: &Place<'_>,
) -> Result<Option<Reader<'b>>, NamedError> {
    let mut entries = Entries::open(&mut reader, at)?;
    let mut found = None;
    while let Some(other) = entries.next(&mut reader, at)? {
        if other == number && !reader.at_nil() {
            found = Some(reader);
        }
        reader.skip(at)?;
    }
    Ok(found)
}
