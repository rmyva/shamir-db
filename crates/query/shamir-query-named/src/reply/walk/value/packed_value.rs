//! A MessagePack value of its own inside of bytes, the `details` of an audit
//! record: a port of `projectAuditRecord` (`project-result.ts`).

use shamir_collections::TFxSet;

use crate::json::Place;
use crate::reply::bytes::{Reader, Token};
use crate::reply::out::Writer;
use crate::reply::walk::root::Walk;
use crate::NamedError;

impl Walk<'_> {
    /// The value with its members by their own names. The bytes themselves when
    /// they are not exactly one value of texts, numbers, lists and maps with a
    /// text for every key, or when it is nested too deep for a reply.
    pub(in crate::reply::walk) fn packed_value(
        &mut self,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
    ) -> Result<(), NamedError> {
        let bytes = &reader.bytes(at)?;
        if self.is_one_value(bytes, at) {
            self.plain_value(&mut Reader::new(bytes), at)
        } else {
            self.out.bytes(bytes, at)
        }
    }

    /// Walked once without a text.
    fn is_one_value(&mut self, bytes: &[u8], at: &Place<'_>) -> bool {
        let out = std::mem::replace(&mut self.out, Writer::silent());
        let reader = &mut Reader::new(bytes);
        let read = self.plain_value(reader, at);
        self.out = out;
        read.and_then(|()| reader.finish(at)).is_ok()
    }

    fn plain_value(&mut self, reader: &mut Reader<'_>, at: &Place<'_>) -> Result<(), NamedError> {
        match reader.token(at)? {
            Token::Array(count) => {
                self.out.open_array(at)?;
                for index in 0..count {
                    self.plain_value(reader, &at.index(index)?)?;
                }
                self.out.close_array(at)
            }
            Token::Map(count) => {
                let map = &mut self.out.open_user_map(at)?;
                let mut seen = TFxSet::default();
                for _ in 0..count {
                    let name = reader.text(at)?;
                    if !seen.insert(name) {
                        return Err(at.refuse("the value has a member twice"));
                    }
                    let here = &at.key(name)?;
                    self.out.user_key(map, name, here)?;
                    self.plain_value(reader, here)?;
                }
                self.out.close_user_map(map, at)
            }
            scalar => self.out.scalar(&scalar, at),
        }
    }
}
