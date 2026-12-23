//! Which dictionary names the field ids of each referenced operation result.
//! A sub-batch or loop body spanning repositories has one per operation.

use std::sync::Arc;

use shamir_query_types::read::{FieldId, OpSlot};
use shamir_types::core::interner::Interner;
use shamir_types::types::common::TMap;
use tokio::sync::OnceCell;

use super::resolve::field_spelling;

/// The dictionaries behind one operation's result.
#[derive(Default)]
pub struct ResultNames {
    /// `None` when the result has no repository of its own: its nested
    /// results are named by `nested`.
    own: Option<Arc<OnceCell<Interner>>>,
    nested: TMap<OpSlot, ResultNames>,
}

/// Dictionaries by operation slot.
pub type Producers = TMap<OpSlot, ResultNames>;

impl ResultNames {
    /// `own` must already be loaded.
    pub fn new(own: Option<Arc<OnceCell<Interner>>>, nested: Producers) -> Self {
        Self { own, nested }
    }

    pub(crate) fn names(&self) -> Names<'_> {
        Names {
            interner: self.own.as_deref().and_then(OnceCell::get),
            nested: Some(&self.nested),
        }
    }
}

/// The dictionary in force at one point of a result.
#[derive(Clone, Copy)]
pub struct Names<'a> {
    interner: Option<&'a Interner>,
    nested: Option<&'a Producers>,
}

impl<'a> Names<'a> {
    /// One dictionary for the whole result.
    pub fn of(interner: &'a Interner) -> Self {
        Self {
            interner: Some(interner),
            nested: None,
        }
    }

    /// The names of the nested result of `op`.
    pub(crate) fn child(self, op: &OpSlot) -> Self {
        match self.nested.and_then(|nested| nested.get(op)) {
            Some(child) => child.names(),
            None => Self {
                interner: self.interner,
                nested: None,
            },
        }
    }

    pub(crate) fn spelling(self, id: FieldId) -> Option<String> {
        field_spelling(self.interner?, id)
    }
}
