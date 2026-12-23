//! Live repo scope and dictionary fixture helper for db_handler tests.

use shamir_db::ShamirDb;
use shamir_query_builder::dict::LocalFieldDictionary;
use shamir_query_types::read::{FieldId, ScopeTable};

/// Build the live wire scope fence for `db_name`/`repo` together with a
/// [`LocalFieldDictionary`] whose spellings resolve to the ids the repo
/// interner issues for `fields` (touching each spelling in order, so the
/// same ids back both the builder lowering and the storage key validation).
pub(crate) async fn repo_scope_and_dict(
    db: &ShamirDb,
    db_name: &str,
    repo: &str,
    fields: &[&str],
) -> (LocalFieldDictionary, ScopeTable) {
    let instance = db
        .get_db(db_name)
        .unwrap_or_else(|| panic!("database {db_name} exists"))
        .get_repo(repo)
        .unwrap_or_else(|| panic!("repo {repo} exists"));
    let permit = instance
        .write_domain()
        .admit()
        .await
        .expect("write admission");
    let fence = instance
        .dictionary_incarnation_admitted(&permit)
        .await
        .expect("dictionary fence");
    let mut dict = LocalFieldDictionary::new();
    if !fields.is_empty() {
        let manager = instance.repo_interner().await.expect("repo interner");
        let interner = manager.get().await.expect("interner");
        for field in fields {
            let key = interner
                .touch_ind(field)
                .unwrap_or_else(|error| panic!("interner touch {field:?}: {error}"))
                .into_key();
            let id = FieldId::new(key.id()).expect("interner issued a zero id");
            dict.touch(field, id).expect("dictionary touch");
        }
    }
    (
        dict,
        ScopeTable {
            repo: repo.to_string(),
            incarnation: fence.incarnation.to_vec(),
        },
    )
}
