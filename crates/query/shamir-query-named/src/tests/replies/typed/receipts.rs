//! The typed replies, each below the operation it answers. The shared vectors
//! hold the short forms; a value with all of its members comes from the codec, so
//! a member that is added there does not compile here without one.

use shamir_query_types::read::TypedReplyDto;

use super::catalogues::{access, catalogues, functions, repositories, resources};
use super::directories::{backups, directories};
use super::schemas::{buffers, dictionaries, schemas};
use super::streams::{changes, exports, migrations, replication};
use crate::tests::replies::support::{batch_with_record, typed_record, vector};

/// One typed reply below the operation `a` of a batch.
pub(in crate::tests) struct Typed {
    pub(in crate::tests) name: &'static str,
    /// The operation it answers.
    pub(in crate::tests) entry: &'static str,
    pub(in crate::tests) reply: Vec<u8>,
    /// The record.
    pub(in crate::tests) expected: &'static str,
}

/// The reply of a shared vector.
pub(super) fn shared(name: &'static str, entry: &'static str, expected: &'static str) -> Typed {
    Typed {
        name,
        entry,
        reply: batch_with_record(&vector(name)),
        expected,
    }
}

pub(super) fn written(
    name: &'static str,
    entry: &'static str,
    reply: TypedReplyDto,
    expected: &'static str,
) -> Typed {
    Typed {
        name,
        entry,
        reply: typed_record(reply),
        expected,
    }
}

pub(super) fn text(text: &str) -> String {
    text.to_owned()
}

pub(super) fn some(value: &str) -> Option<Option<String>> {
    Some(Some(value.to_owned()))
}

pub(in crate::tests) fn typed() -> Vec<Typed> {
    [
        exports(),
        changes(),
        migrations(),
        replication(),
        catalogues(),
        repositories(),
        access(),
        resources(),
        functions(),
        schemas(),
        buffers(),
        dictionaries(),
        directories(),
        backups(),
    ]
    .into_iter()
    .flatten()
    .collect()
}
