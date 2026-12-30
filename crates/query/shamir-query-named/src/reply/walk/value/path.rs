//! Field paths in a reply: those of schema rules. A name for every id.

use crate::json::Place;
use crate::reply::bytes::{Reader, Token};
use crate::reply::walk::dictionary::Scope;
use crate::reply::walk::root::Walk;
use crate::NamedError;

impl<'w> Walk<'w> {
    /// `["a", "b"]`.
    pub(in crate::reply::walk) fn id_path(
        &mut self,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'w>,
    ) -> Result<(), NamedError> {
        let count = path_len(reader, at)?;
        self.names(count, reader, at, scope)
    }

    /// `"a"` for a path of one part, as the request writes it.
    pub(in crate::reply::walk) fn field_name(
        &mut self,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'w>,
    ) -> Result<(), NamedError> {
        match path_len(reader, at)? {
            1 => {
                let name = scope.dictionary.name(reader.number(at)?, at)?;
                self.out.text(name, at)
            }
            count => self.names(count, reader, at, scope),
        }
    }

    /// A path, or the record id as `{"identity": true}`.
    pub(in crate::reply::walk) fn field_target(
        &mut self,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'w>,
    ) -> Result<(), NamedError> {
        if !matches!(reader.clone().token(at)?, Token::Map(1)) {
            return self.id_path(reader, at, scope);
        }
        reader.map_len(at)?;
        if reader.number(at)? != 1 {
            return Err(at.refuse("a rule of a schema has no output columns"));
        }
        reader.nil(at)?;
        self.out.open_object(at)?;
        self.out.key("identity", at)?;
        self.out.boolean(true, at)?;
        self.out.close_object(at)
    }

    fn names(
        &mut self,
        count: usize,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'w>,
    ) -> Result<(), NamedError> {
        self.out.open_array(at)?;
        for index in 0..count {
            let at = &at.index(index)?;
            let name = scope.dictionary.name(reader.number(at)?, at)?;
            self.out.text(name, at)?;
        }
        self.out.close_array(at)
    }
}

fn path_len(reader: &mut Reader<'_>, at: &Place<'_>) -> Result<usize, NamedError> {
    match reader.array_len(at)? {
        0 => Err(at.refuse("the reply has a field path without a field")),
        count => Ok(count),
    }
}
