//! Client-side field dictionary for the field-id wire: mirrors the repo's
//! published field ids into a repo-identified scope so textual field
//! spellings lower to the numeric ids the engine expects and the batch
//! auto-attaches that repo's `[repo, Inc]` scope table (FK1 §B.6).

use std::rc::Rc;

use shamir_client::builder::dict::FieldResolver;
use shamir_client::Client;

pub async fn field_dict(
    client: &Client,
    db: &str,
    repo: &str,
    names: &[&str],
) -> Rc<dyn FieldResolver> {
    // Cold bootstrap: op-60 dump first delivers the Inc the op-61 touch is
    // fenced on (field-id-wire §B.2).
    client
        .dump_repo(db, repo)
        .await
        .expect("interner bootstrap dump must succeed");
    let missing: Vec<&str> = names
        .iter()
        .copied()
        .filter(|name| client.resolve_field(db, repo, name).is_none())
        .collect();
    if !missing.is_empty() {
        client
            .touch_fields(db, repo, &missing)
            .await
            .expect("interner touch must succeed");
    }
    let scope = client
        .repo_scope(db, repo)
        .expect("dump must deliver the dictionary scope and incarnation");
    Rc::new(scope)
}

/// The live `[repo, Inc]` scope table for `(db, repo)` from the client's
/// cached repository dictionary (FK1 §B.6) — the mandatory cursor scope
/// fence.
pub fn scope_table(client: &Client, db: &str, repo: &str) -> shamir_query_types::read::ScopeTable {
    let (incarnation, _) = client
        .repo_dictionary(db, repo)
        .expect("dictionary delivered for repo");
    shamir_query_types::read::ScopeTable {
        repo: repo.to_string(),
        incarnation: incarnation.to_vec(),
    }
}
