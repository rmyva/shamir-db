//! Bench-side dictionary scope support for the numeric field-ID wire.
//!
//! Records are keyed by published [`FieldId`]s, so every bench that seeds or
//! filters on textual fields must (a) touch the field spellings in the
//! repo's interner (the server-side first-registration equivalent) and (b)
//! carry the repo's dictionary-incarnation scope on every write batch
//! (`unknown_repo_scope` refusal otherwise). `acquire` does both once per
//! fixture and returns plain `Send` data; `resolver` rebuilds a
//! [`LocalFieldDictionary`] from it anywhere (including inside a bench
//! iteration), since the interner's id assignment per fresh repo is
//! deterministic.

use std::rc::Rc;

use shamir_db::ShamirDb;
use shamir_query_builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_query_types::read::{FieldId, ScopeTable};

/// Touched field spellings + the repo's wire scope, `Send` so it can cross
/// a `bench_batched_async` setup closure.
#[derive(Clone)]
pub(crate) struct BenchScope {
    pub fields: Vec<(String, FieldId)>,
    pub stable: ScopeTable,
}

/// Touch `fields` in the `db`/`repo` interner and capture the wire scope.
pub(crate) async fn acquire(
    shamir: &ShamirDb,
    db_name: &str,
    repo: &str,
    fields: &[&str],
) -> BenchScope {
    let db = shamir
        .get_db(db_name)
        .unwrap_or_else(|| panic!("bench db {db_name} not found"));
    let repo_instance = db
        .get_repo(repo)
        .unwrap_or_else(|| panic!("bench repo {db_name}.{repo} not found"));
    let permit = repo_instance
        .write_domain()
        .admit()
        .await
        .expect("bench write admission");
    let fence = repo_instance
        .dictionary_incarnation_admitted(&permit)
        .await
        .expect("bench dictionary fence");
    let mgr = repo_instance
        .repo_interner()
        .await
        .expect("bench interner manager");
    let interner = mgr.get().await.expect("bench interner");
    let mut touched = Vec::with_capacity(fields.len());
    for field in fields {
        let key = interner
            .touch_ind(field)
            .unwrap_or_else(|e| panic!("bench interner touch {field:?}: {e}"))
            .into_key();
        let id = FieldId::new(key.id()).expect("bench interner issued a zero id");
        touched.push((field.to_string(), id));
    }
    BenchScope {
        fields: touched,
        stable: ScopeTable {
            repo: repo.to_string(),
            incarnation: fence.incarnation.to_vec(),
        },
    }
}

/// Build a [`FieldResolver`] over an acquired scope.
pub(crate) fn resolver(scope: &BenchScope) -> Rc<dyn FieldResolver> {
    let mut dict = LocalFieldDictionary::new();
    for (field, id) in &scope.fields {
        dict.touch(field, *id)
            .expect("bench dictionary touch failed");
    }
    Rc::new(dict)
}
