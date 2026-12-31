//! The end of an offline batch.

use std::rc::Rc;

use shamir_query_types::batch::BatchRequest;

use super::Batch;
use crate::batch::offline::{BatchKind, BodyNames, Fields, Offline};
use crate::batch::BuildError;

impl Batch<Offline> {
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
