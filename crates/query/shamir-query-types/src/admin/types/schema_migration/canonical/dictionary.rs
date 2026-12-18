//! Per-repo pinned dictionary that resolves id-addressed field paths back to
//! their canonical semantic spellings for the migration checksum (FK1 §11:
//! the canonical semantic checksum is computed against the operation's
//! pinned dictionary, never against the new wire bytes).

use shamir_collections::TMap;

use crate::admin::types::schema_migration::canonical::body::SchemaMigrationCanonicalError;
use crate::read::{FieldId, IdPath};

/// Reverse view of one repository's published dictionary: id → spelling.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PinnedFieldDictionary {
    names: TMap<FieldId, String>,
}

impl PinnedFieldDictionary {
    /// An empty dictionary (every resolution misses).
    pub fn new() -> Self {
        Self::default()
    }

    /// Pin dump pairs `[(FieldId, spelling)]`; id 0 is refused.
    pub fn from_pairs<'a>(
        pairs: impl IntoIterator<Item = (FieldId, &'a str)>,
    ) -> Result<Self, SchemaMigrationCanonicalError> {
        let mut dictionary = Self::new();
        for (id, name) in pairs {
            dictionary.insert(id, name)?;
        }
        Ok(dictionary)
    }

    /// Pin one id → spelling entry; id 0 is refused.
    pub fn insert(&mut self, id: FieldId, name: &str) -> Result<(), SchemaMigrationCanonicalError> {
        if id.get() == 0 {
            return Err(SchemaMigrationCanonicalError::InvalidModel(
                "canonical dictionary entry must use a nonzero field id".to_owned(),
            ));
        }
        self.names.insert(id, name.to_owned());
        Ok(())
    }

    /// Canonical semantic spelling of one id-addressed path segment.
    pub fn resolve(&self, id: FieldId) -> Result<&str, SchemaMigrationCanonicalError> {
        self.names.get(&id).map(String::as_str).ok_or_else(|| {
            SchemaMigrationCanonicalError::InvalidModel(format!(
                "field id {} is missing from the pinned repository dictionary",
                id.get()
            ))
        })
    }

    /// Canonical semantic spellings of one id-addressed path, root to leaf.
    pub fn resolve_path<'a>(
        &'a self,
        path: &IdPath,
    ) -> Result<Vec<&'a str>, SchemaMigrationCanonicalError> {
        path.segments().iter().map(|id| self.resolve(*id)).collect()
    }
}

/// Dictionaries pinned per repository for one canonical checksum computation
/// (an operation resolves through the dictionary of its own `repo`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MigrationDictionaries {
    by_repo: TMap<String, PinnedFieldDictionary>,
}

impl MigrationDictionaries {
    /// No pinned repositories: every DDL-field-path operation refuses.
    pub fn new() -> Self {
        Self::default()
    }

    /// Pin one repository's dictionary.
    pub fn pin(&mut self, repo: impl Into<String>, dictionary: PinnedFieldDictionary) {
        self.by_repo.insert(repo.into(), dictionary);
    }

    /// The dictionary pinned for `repo`; an unpinned repo refuses closed.
    pub fn for_repo(
        &self,
        repo: &str,
    ) -> Result<&PinnedFieldDictionary, SchemaMigrationCanonicalError> {
        self.by_repo.get(repo).ok_or_else(|| {
            SchemaMigrationCanonicalError::InvalidModel(format!(
                "canonical DDL field paths require a pinned repository dictionary for repo {repo:?}; numeric FieldIds cannot substitute for historical semantic names"
            ))
        })
    }
}
