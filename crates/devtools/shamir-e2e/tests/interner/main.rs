//! Interner end-to-end suite: TSet-of-maps over the real wire, the client
//! field-map cache ops, and ambient interner-delta sync.

mod cache_ops;
mod delta_sync;
mod named_rows;
mod set_insert;
mod stale_dictionary;

use std::rc::Rc;

use shamir_client::builder::dict::FieldResolver;
use shamir_client::Client;

/// Field dictionary for `(db, repo)` lowered through the client's interner
/// cache (explicit touch via BatchOp 61; ids come only from the server).
/// A cold client bootstraps with an op-60 dump FIRST (field-id-wire §B.2):
/// the touch request (op 61) is fenced on the Inc the dump delivered.
pub async fn field_dict(
    client: &Client,
    db: &str,
    repo: &str,
    names: &[&str],
) -> Rc<dyn FieldResolver> {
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
            .expect("field touch");
    }
    let scope = client
        .repo_scope(db, repo)
        .expect("dump must deliver the dictionary scope and incarnation");
    Rc::new(scope)
}
