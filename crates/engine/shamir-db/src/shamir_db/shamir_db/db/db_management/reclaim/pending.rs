//! One entry of the persisted list of data still to be removed.

use std::path::{Path, PathBuf};

use crate::types::value::QueryValue;

/// A repository directory, or one table store of the repository living there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::shamir_db) struct PendingRemoval {
    pub(super) dir: PathBuf,
    pub(super) store: Option<String>,
    // A directory claimed by a creation, not one a drop released.
    claim: bool,
}

impl PendingRemoval {
    pub(super) fn directory(dir: PathBuf) -> Self {
        Self {
            dir,
            store: None,
            claim: false,
        }
    }

    pub(super) fn claim(dir: PathBuf) -> Self {
        Self {
            claim: true,
            ..Self::directory(dir)
        }
    }

    pub(super) fn store(dir: PathBuf, store: String) -> Self {
        Self {
            store: Some(store),
            ..Self::directory(dir)
        }
    }

    /// `[dir]`, `[dir, null]` for a claim, or `[dir, store]`; under the data directory `dir` is relative,
    /// as in the catalogue, so a moved or restored directory keeps working.
    pub(super) fn encode(&self, root: Option<&Path>) -> QueryValue {
        let dir = match root.and_then(|root| self.dir.strip_prefix(root).ok()) {
            Some(rest) => rest
                .components()
                .map(|part| part.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/"),
            None => self.dir.to_string_lossy().into_owned(),
        };
        let mut parts = vec![QueryValue::Str(dir)];
        parts.extend(self.store.clone().map(QueryValue::Str));
        parts.extend(self.claim.then_some(QueryValue::Null));
        QueryValue::List(parts)
    }

    pub(super) fn decode(value: &QueryValue, root: Option<&Path>) -> Option<Self> {
        let parts = value.as_array()?;
        let dir = parts.first()?.as_str()?;
        let dir = match root {
            Some(root) if Path::new(dir).is_relative() => dir
                .split('/')
                .fold(root.to_path_buf(), |path, part| path.join(part)),
            _ => PathBuf::from(dir),
        };
        let (store, claim) = match parts.get(1) {
            Some(QueryValue::Null) => (None, true),
            Some(store) => (Some(store.as_str()?.to_string()), false),
            None => (None, false),
        };
        Some(Self { dir, store, claim })
    }
}
