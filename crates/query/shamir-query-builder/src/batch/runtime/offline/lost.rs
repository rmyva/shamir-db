//! What a request loses on its way to numbers besides its field names: aliases
//! and labels, which the wire knows by their position.

use std::rc::Rc;

use shamir_collections::TFxMap;
use shamir_query_types::batch::BatchRequest;
use shamir_query_types::read::with_local_field_ids;

use super::kind::{BatchKind, Sealed};
use super::Fields;
use crate::batch::{Batch, BuildError};

/// The names of one batch body.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BodyNames {
    /// The debug name of the batch.
    pub name: Option<String>,
    /// Its operations, by op slot.
    pub entries: Vec<EntryNames>,
}

/// The names of one operation, or of the read of a cursor.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EntryNames {
    pub alias: String,
    /// The declared labels of a read, one per select item; `None` when it was
    /// not registered as a query, so that they are not known.
    pub labels: Option<Vec<Option<String>>>,
    /// The body this operation runs.
    pub body: Option<BodyNames>,
}

/// The kind of a batch that is written by name: it becomes the named form and
/// nothing else. [`OfflineNames::batch`](super::OfflineNames::batch) makes one.
#[derive(Debug, Clone)]
pub struct Offline {
    fields: Rc<Fields>,
    /// What is known of an operation, by its slot.
    kept: TFxMap<u64, EntryNames>,
}

impl Offline {
    pub(super) fn new(fields: Rc<Fields>) -> Self {
        Self {
            fields,
            kept: TFxMap::default(),
        }
    }

    /// The names of the whole batch, and the dictionary of its fields.
    pub(in crate::batch) fn into_names(
        mut self,
        name: Option<String>,
        aliases: impl Iterator<Item = String>,
    ) -> (BodyNames, Rc<Fields>) {
        let entries = aliases.zip(0..).map(|(alias, slot)| EntryNames {
            alias,
            ..self.kept.remove(&slot).unwrap_or_default()
        });
        let entries = entries.collect();
        (BodyNames { name, entries }, self.fields)
    }
}

impl Sealed for Offline {}

impl BatchKind for Offline {
    const OFFLINE: bool = true;

    type Body = Batch<Offline>;

    fn open(body: Batch<Offline>) -> Result<(BatchRequest, Option<BodyNames>), BuildError> {
        let (batch, names, _) = body.into_parts()?;
        Ok((batch, Some(names)))
    }

    fn keep_body(&mut self, slot: u64, names: BodyNames) {
        self.kept.entry(slot).or_default().body = Some(names);
    }

    fn keep_labels(&mut self, slot: u64, labels: Vec<Option<String>>) {
        self.kept.entry(slot).or_default().labels = Some(labels);
    }

    fn codec<T>(run: impl FnOnce() -> T) -> T {
        with_local_field_ids(run)
    }
}
