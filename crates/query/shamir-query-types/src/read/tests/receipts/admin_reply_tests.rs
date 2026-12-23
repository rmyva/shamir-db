use std::collections::BTreeMap;

use serde::Deserialize;

use crate::read::{admin_reply_members, is_admin_reply, ADMIN_REPLY_MEMBERS, JOURNAL_HOLD_MEMBERS};

#[derive(Deserialize)]
struct Vectors {
    replies: BTreeMap<String, Vec<Vec<String>>>,
    journal_hold: Vec<String>,
}

/// The TypeScript client is held to the same file.
#[test]
fn the_shared_vector_is_the_table() {
    let vectors: Vectors = serde_json::from_str(include_str!(
        "../../../../test-vectors/admin_reply_members.json"
    ))
    .unwrap();
    let table: BTreeMap<String, Vec<Vec<String>>> = ADMIN_REPLY_MEMBERS
        .iter()
        .map(|(key, lists)| {
            let lists = lists
                .iter()
                .map(|list| list.iter().map(|m| (*m).to_owned()).collect())
                .collect();
            ((*key).to_owned(), lists)
        })
        .collect();
    assert_eq!(table, vectors.replies);
    assert_eq!(JOURNAL_HOLD_MEMBERS, vectors.journal_hold);
}

/// Members are named by their number, so no two replies of a key may match.
#[test]
fn the_replies_of_one_key_differ_in_length() {
    for (key, lists) in ADMIN_REPLY_MEMBERS {
        for list in *lists {
            assert_eq!(admin_reply_members(key, list.len()), Some(*list), "{key}");
            assert!(is_admin_reply(list), "{key}");
        }
    }
}
