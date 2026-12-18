//! Interner end-to-end suite: TSet-of-maps over the real wire, the client
//! field-map cache ops, and ambient interner-delta sync.

mod cache_ops;
mod delta_sync;
mod set_insert;

use shamir_client::builder::dict::LocalFieldDictionary;
use shamir_client::Client;
use shamir_query_types::read::FieldId;

/// Field dictionary for `(db, repo)` lowered through the client's interner
/// cache (explicit touch via BatchOp 61; ids come only from the server).
pub async fn field_dict(
    client: &Client,
    db: &str,
    repo: &str,
    names: &[&str],
) -> LocalFieldDictionary {
    let pairs = client
        .touch_fields(db, repo, names)
        .await
        .expect("field touch");
    let mut dict = LocalFieldDictionary::new();
    for (name, id) in pairs {
        let id = FieldId::new(id).expect("interner issued a zero id");
        dict.touch(&name, id).expect("dictionary touch");
    }
    dict
}
