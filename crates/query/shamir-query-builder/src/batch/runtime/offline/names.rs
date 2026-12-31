//! The dictionary of a program without a server.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use shamir_collections::TFxMap;
#[cfg(feature = "crypto")]
use shamir_query_types::admin::types::schema_migration::{
    MigrationDictionaries, PinnedFieldDictionary, SchemaMigrationCanonicalError,
};
use shamir_query_types::read::{FieldId, ScopeTable, LOCAL_FIELD_ID_FLOOR};

use super::Offline;
use crate::batch::Batch;
use crate::dict::{DictError, FieldResolver};

/// The next id. No two names of this process share one, whatever repository or
/// [`OfflineNames`] they belong to, so an id in a wrong place is never the name
/// of another field.
static NEXT_ID: AtomicU64 = AtomicU64::new(LOCAL_FIELD_ID_FLOOR);

/// The field names of a program that has no server. Every name is known here:
/// the server resolves them when it gets the request.
///
/// ```ignore
/// let names = OfflineNames::new();
/// let main = names.repo("main");
/// let mut batch = names.batch();
/// batch.try_insert("add", insert("users").row(doc().set("name", "Ann")?), &main)?;
/// batch.try_query("adults", Query::from("users").with_scope(main).where_gt("age", 18))?;
/// let request = OfflineRequest::execute("shop", batch)?;
/// ```
///
/// A clone is the same dictionary. One can serve many requests; it only grows.
#[derive(Debug, Clone, Default)]
pub struct OfflineNames {
    fields: Rc<Fields>,
}

impl OfflineNames {
    pub fn new() -> Self {
        Self::default()
    }

    /// The scope of `repo`, for every builder that takes one. Tables without an
    /// explicit repository are in `"main"`.
    ///
    /// A field in an operation on another repository than that of its scope is
    /// refused when the request is written.
    pub fn repo(&self, repo: &str) -> Rc<dyn FieldResolver> {
        Rc::new(RepoNames {
            fields: Rc::clone(&self.fields),
            repo: Rc::from(repo),
        })
    }

    /// An empty batch that takes the scopes of [`Self::repo`]. Nested bodies are
    /// batches of this kind, too.
    pub fn batch(&self) -> Batch<Offline> {
        Batch::of(Offline::new(Rc::clone(&self.fields)))
    }

    /// What the checksum of a migration is made from: the names of the fields in
    /// its steps, for
    /// [`SchemaMigrationSet::checksums`](crate::SchemaMigrationSet::checksums).
    /// Build the steps first.
    #[cfg(feature = "crypto")]
    pub fn migration_dictionaries(
        &self,
    ) -> Result<MigrationDictionaries, SchemaMigrationCanonicalError> {
        let known = self.fields.0.borrow();
        let mut dictionaries = MigrationDictionaries::new();
        for (repo, ids) in &known.ids {
            let names = ids.iter().map(|(name, id)| (*id, &**name));
            dictionaries.pin(&**repo, PinnedFieldDictionary::from_pairs(names)?);
        }
        Ok(dictionaries)
    }

    pub(super) fn fields(&self) -> &Rc<Fields> {
        &self.fields
    }
}

/// The names and their ids, both ways.
#[derive(Debug, Default)]
pub(in crate::batch) struct Fields(RefCell<Spellings>);

#[derive(Debug, Default)]
struct Spellings {
    ids: TFxMap<Rc<str>, TFxMap<Rc<str>, FieldId>>,
    /// Repository and name of each id.
    names: TFxMap<u64, (Rc<str>, Rc<str>)>,
}

impl Fields {
    fn id(&self, repo: &Rc<str>, name: &str) -> Result<FieldId, DictError> {
        let mut known = self.0.borrow_mut();
        let ids = known.ids.entry(Rc::clone(repo)).or_default();
        if let Some(id) = ids.get(name) {
            return Ok(*id);
        }
        let number = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let id = FieldId::new(number)
            .filter(|id| id.is_local())
            .ok_or(DictError::InvalidFieldId(number))?;
        let name: Rc<str> = Rc::from(name);
        ids.insert(Rc::clone(&name), id);
        known.names.insert(number, (Rc::clone(repo), name));
        Ok(id)
    }

    pub(super) fn spelled(&self, id: u64) -> Option<(Rc<str>, Rc<str>)> {
        self.0.borrow().names.get(&id).cloned()
    }
}

/// The names of one repository.
struct RepoNames {
    fields: Rc<Fields>,
    repo: Rc<str>,
}

impl FieldResolver for RepoNames {
    fn field(&self, name: &str) -> Result<FieldId, DictError> {
        self.fields.id(&self.repo, name)
    }

    /// The entry of no server, see [`is_offline`].
    fn scope_tables(&self) -> Vec<ScopeTable> {
        vec![ScopeTable {
            repo: self.repo.to_string(),
            incarnation: Vec::new(),
        }]
    }
}

/// Whether a scope is one of [`OfflineNames`]. A server's dictionary has an
/// incarnation of 16 bytes, and the codec writes no other.
pub(crate) fn is_offline(table: &ScopeTable) -> bool {
    table.incarnation.is_empty()
}
