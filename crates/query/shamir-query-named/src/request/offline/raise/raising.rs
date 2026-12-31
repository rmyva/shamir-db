//! The walk itself, what a place inherits, and the request root.

use std::rc::Rc;

use shamir_query_builder::batch::offline::EntryNames;

use super::batch::Body;
use super::read::Columns;
use crate::json::Place;
use crate::reply::{Reader, Writer};
use crate::request::offline::Confirm;
use crate::request::MAIN;
use crate::tables::Tables;
use crate::{NamedError, NamedErrorKind};

/// Where the walk gets the name of a field id from.
pub(crate) trait Spelling {
    /// The name of `id` in `repo`, or why it has none there.
    fn name(&self, repo: &str, id: u64) -> Result<Rc<str>, String>;
}

/// One walk over a numeric request.
pub(crate) struct Raising<'r> {
    pub(super) tables: &'static Tables,
    spelling: &'r dyn Spelling,
    pub(super) confirm: Confirm,
    pub(super) out: Writer,
}

/// What the place of a value inherits from the request around it.
#[derive(Clone, Copy)]
pub(super) struct Scope<'s> {
    /// The repository the field ids belong to.
    pub(super) repo: &'s str,
    /// What is known of this operation, or of the root: its labels, its body.
    pub(super) own: &'s EntryNames,
    /// The operations `$query` and `after` name.
    pub(super) body: Option<&'s Body<'s>>,
    /// The output columns of the read around this place.
    pub(super) columns: Option<&'s Columns>,
    /// Where an output column can be named: in `having` and in the order.
    pub(super) outputs: bool,
    /// The position in the nearest list: the output slot of a select item.
    pub(super) slot: usize,
    /// Where the word `confirm` has a meaning. A migration has no place for it.
    pub(super) confirms: bool,
    /// Inside of a new record, whose fields may not be named like an expression.
    pub(super) inserted: bool,
}

impl<'r> Raising<'r> {
    pub(crate) fn new(
        tables: &'static Tables,
        spelling: &'r dyn Spelling,
        confirm: Confirm,
    ) -> Self {
        Self {
            tables,
            spelling,
            confirm,
            // The reader of the form has a limit and says so.
            out: Writer::bounded(usize::MAX),
        }
    }

    /// The JSON text of the request in `wire`. `names` are those of the root:
    /// the body of a batch or the labels of a cursor.
    pub(crate) fn request(
        mut self,
        wire: &[u8],
        names: &EntryNames,
    ) -> Result<Vec<u8>, NamedError> {
        let at = &Place::ROOT;
        let reader = &mut Reader::new(wire);
        let scope = &Scope {
            repo: MAIN,
            own: names,
            body: None,
            columns: None,
            outputs: false,
            slot: 0,
            confirms: true,
            inserted: false,
        };
        self.out.open_object(at)?;
        self.flattened("DbRequest", reader, at, scope)?;
        self.out.close_object(at)?;
        reader.finish(at)?;
        Ok(self.out.into_text())
    }

    /// The name of a field of the repository in scope.
    pub(super) fn name(&self, id: u64, repo: &str, at: &Place<'_>) -> Result<Rc<str>, NamedError> {
        self.spelling
            .name(repo, id)
            .map_err(|reason| at.fail(NamedErrorKind::Name, reason))
    }

    /// The bytes are those of the codec, so they and the tables disagree.
    pub(super) fn contradiction(&self, what: &str, at: &Place<'_>) -> NamedError {
        at.fail(
            NamedErrorKind::Internal,
            format!("the tables do not describe {what} as the codec writes it"),
        )
    }
}
