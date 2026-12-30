//! The entries of an offline batch that differ from those of a numeric one: a
//! nested body stays a batch of this kind, so its aliases and labels are kept.

use std::rc::Rc;

use shamir_collections::{new_map, TMap};
use shamir_query_types::batch::{BatchOp, BatchRequest, ForEachOp, SubBatchOp};
use shamir_query_types::filter::FilterValue;
use shamir_query_types::read::BindingSlot;

use super::Batch;
use crate::batch::offline::{BatchKind, BodyNames, Fields, Offline};
use crate::batch::{BuildError, Handle};

impl Batch<Offline> {
    /// Embed a body with its bindings, as `sub_batch` of a numeric batch does.
    /// The bindings are read by [`crate::val::param`] and written as `p0`, `p1`
    /// and so on.
    pub fn sub_batch(
        &mut self,
        alias: impl Into<String>,
        inner: Batch<Offline>,
        bind: TMap<BindingSlot, FilterValue>,
    ) -> Handle {
        let (batch, names) = self.body_of(inner);
        self.add_body(alias, BatchOp::Batch(SubBatchOp { batch, bind }), names)
    }

    /// Embed a body without bindings.
    pub fn sub_batch_no_bind(&mut self, alias: impl Into<String>, inner: Batch<Offline>) -> Handle {
        self.sub_batch(alias, inner, new_map())
    }

    /// Run a body once per element of `over`, as `for_each` of a numeric batch
    /// does: the element is the binding `bind_row`.
    pub fn for_each(
        &mut self,
        alias: impl Into<String>,
        over: impl Into<FilterValue>,
        bind_row: u64,
        inner: Batch<Offline>,
    ) -> Handle {
        let (batch, names) = self.body_of(inner);
        let op = ForEachOp {
            over: over.into(),
            bind_row: BindingSlot(bind_row),
            batch,
        };
        self.add_body(alias, BatchOp::ForEach(op), names)
    }

    fn add_body(&mut self, alias: impl Into<String>, op: BatchOp, names: BodyNames) -> Handle {
        let handle = self.add_entry(alias, op, true);
        self.kind.keep_body(handle.slot(), names);
        handle
    }

    /// What is wrong with the body is told by the outer batch.
    fn body_of(&mut self, inner: Batch<Offline>) -> (BatchRequest, BodyNames) {
        match inner.into_parts() {
            Ok((batch, names, _)) => (batch, names),
            Err(error) => {
                self.deferred_errors.push(error);
                Default::default()
            }
        }
    }

    /// The numeric entries after the checks every batch goes through, and what
    /// their numbers stand for.
    pub(in crate::batch) fn into_parts(
        self,
    ) -> Result<(BatchRequest, BodyNames, Rc<Fields>), BuildError> {
        // The checks decode the rows again.
        Offline::codec(|| self.validate())?;
        let request = self.request();
        let (names, fields) = self.kind.into_names(self.name, self.queries.into_keys());
        Ok((request, names, fields))
    }
}
