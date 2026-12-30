//! The lists the outcome of a request is told by are those of the TypeScript
//! client.

use std::fs::read_to_string;

use shamir_collections::TFxSet;
use shamir_query_types::wire::WireFaultCode;

use crate::reply::effect_lists;

const FILES: [&str; 2] = [
    concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../client/shamir-client-ts/src/core/client/api/repeatable.ts"
    ),
    concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../client/shamir-client-ts/src/core/support/errors.ts"
    ),
];

/// The words between `const NAME ... new Set([` and `])`.
fn words<'s>(source: &'s str, name: &str) -> Option<TFxSet<&'s str>> {
    let (_, declared) = source.split_once(&format!("const {name}: "))?;
    let (_, words) = declared.split_once("([")?;
    let (words, _) = words.split_once("])")?;
    Some(words.split('\'').skip(1).step_by(2).collect())
}

#[test]
fn the_lists_are_those_of_the_typescript_client() {
    let sources = FILES.map(|path| read_to_string(path).unwrap());
    for (name, ours) in effect_lists() {
        let theirs = sources.iter().find_map(|source| words(source, name));
        let mut theirs = theirs.unwrap_or_else(|| panic!("TypeScript has no {name}"));
        if name == "UNKNOWN_OUTCOME_CODES" {
            // It also has names for failures of the client itself.
            theirs.retain(|word| WireFaultCode::from_label(word).is_some());
        }
        let ours: TFxSet<&str> = ours.into_iter().collect();
        assert_eq!(ours, theirs, "{name}");
        assert!(ours.len() > 2, "{name}: {ours:?}");
    }
}
