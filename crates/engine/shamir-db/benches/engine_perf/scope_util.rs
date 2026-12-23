//! Standalone-bench copy of the numeric field-ID wire scope support.
//!
//! Records are keyed by published [`FieldId`]s, so every bench that seeds or
//! filters on textual fields must (a) touch the field spellings in the
//! repo's interner and (b) carry the repo's dictionary-incarnation scope on
//! every write batch (`unknown_repo_scope` refusal otherwise). Included via
//! `#[path]` by each bench binary that needs it (the `benches/` folder is at
//! its 7-entry layout limit, so the shared file lives in `engine_perf/`).

use std::rc::Rc;

use shamir_db::ShamirDb;
use shamir_query_builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_query_types::read::{FieldId, ScopeTable};

/// Touch `fields` in the `db`/`repo` interner; return the resolver to lower
/// textual spellings with plus the `ScopeTable` the batch must carry.
pub(crate) async fn acquire(
    shamir: &ShamirDb,
    db_name: &str,
    repo: &str,
    fields: &[&str],
) -> (Rc<dyn FieldResolver>, ScopeTable) {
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
    let mut dict = LocalFieldDictionary::new();
    for field in fields {
        let key = interner
            .touch_ind(field)
            .unwrap_or_else(|e| panic!("bench interner touch {field:?}: {e}"))
            .into_key();
        let id = FieldId::new(key.id()).expect("bench interner issued a zero id");
        dict.touch(field, id)
            .expect("bench dictionary touch failed");
    }
    let scope = ScopeTable {
        repo: repo.to_string(),
        incarnation: fence.incarnation.to_vec(),
    };
    (Rc::new(dict), scope)
}
