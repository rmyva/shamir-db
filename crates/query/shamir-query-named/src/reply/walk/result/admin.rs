//! Positional replies: a map-valued result of an administrative operation
//! travels as its values alone, named by the table all clients share.

use shamir_query_types::read::{admin_reply_members, ADMIN_REPLY_MEMBERS, JOURNAL_HOLD_MEMBERS};

use crate::json::Place;
use crate::reply::bytes::{Reader, Token};
use crate::reply::walk::dictionary::Scope;
use crate::reply::walk::root::Walk;
use crate::reply::OpKind;
use crate::NamedError;

/// A member whose rows are positional themselves.
const HOLDS: &str = "journal_holds";

impl<'w> Walk<'w> {
    /// A record that is no map: the values of an administrative reply, or a
    /// value as it is.
    pub(super) fn result_row(
        &mut self,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'w>,
    ) -> Result<(), NamedError> {
        let count = match reader.clone().token(at)? {
            Token::Map(_) => {
                return Err(at.refuse("the reply has a map where a plain result belongs"))
            }
            Token::Array(count) => count,
            _ => return self.data(reader, at, scope),
        };
        let OpKind::Other { reply_key, .. } = &self.answered(scope, at)?.kind else {
            return self.data(reader, at, scope);
        };
        if !ADMIN_REPLY_MEMBERS.iter().any(|(key, _)| key == reply_key) {
            return self.data(reader, at, scope);
        }
        let members = admin_reply_members(reply_key, count).ok_or_else(|| {
            at.refuse(format!(
                "a reply of {reply_key:?} with {count} values is not known"
            ))
        })?;
        reader.array_len(at)?;
        self.out.open_object(at)?;
        for member in members {
            let here = &at.key(member)?;
            self.out.key(member, here)?;
            if *member == HOLDS {
                self.holds(reader, here, scope)?;
            } else {
                self.data(reader, here, scope)?;
            }
        }
        self.out.close_object(at)
    }

    fn holds(
        &mut self,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'w>,
    ) -> Result<(), NamedError> {
        self.out.open_array(at)?;
        for index in 0..reader.array_len(at)? {
            let at = &at.index(index)?;
            if reader.array_len(at)? != JOURNAL_HOLD_MEMBERS.len() {
                return Err(at.refuse("a hold of the journal has another number of values"));
            }
            self.out.open_object(at)?;
            for member in JOURNAL_HOLD_MEMBERS {
                let here = &at.key(member)?;
                self.out.key(member, here)?;
                self.data(reader, here, scope)?;
            }
            self.out.close_object(at)?;
        }
        self.out.close_array(at)
    }
}
