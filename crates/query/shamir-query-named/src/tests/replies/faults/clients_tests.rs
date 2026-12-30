//! The lists the outcome of a request is told by are those of the TypeScript
//! client, but for the differences named here. A test fails when the client
//! changes its own (#2838): then the difference is taken out.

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

/// A list, the words only this crate has in it and those only TypeScript has.
type Difference = (
    &'static str,
    &'static [&'static str],
    &'static [&'static str],
);

const DIFFERENCES: [Difference; 3] = [
    // A commit without a known end is answered with the code only this crate
    // has. The others come before a commit: a transaction left nothing.
    (
        "UNKNOWN_OUTCOME_CODES",
        &["wal_requires_reopen"],
        &["schema_migration_in_doubt", "timeout"],
    ),
    // A migration in doubt refuses other requests before they run.
    ("AFTER_OPS", &[], &["schema_migration_in_doubt"]),
    // They need the leader, the same request is refused again.
    (
        "RETRYABLE_ERROR_CODES",
        &[],
        &[
            "online_backup_follower_read_only",
            "read_only_replica",
            "schema_migration_follower_read_only",
        ],
    ),
];

/// The words of `some` that `others` lacks, in order.
fn missing<'s>(some: &TFxSet<&'s str>, others: &TFxSet<&str>) -> Vec<&'s str> {
    let mut words: Vec<&str> = some
        .iter()
        .copied()
        .filter(|word| !others.contains(word))
        .collect();
    words.sort_unstable();
    words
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
        let named = DIFFERENCES.iter().find(|(list, ..)| *list == name);
        let (_, only_ours, only_theirs) = named.copied().unwrap_or((name, &[], &[]));
        assert_eq!(missing(&ours, &theirs), only_ours, "{name}: only here");
        assert_eq!(missing(&theirs, &ours), only_theirs, "{name}: only there");
        assert!(ours.len() > 2, "{name}: {ours:?}");
    }
}

/// Subscriptions start after the commit, and `unknown_table` is their refusal:
/// TypeScript does not know it yet (#2838).
#[test]
fn typescript_has_no_rule_for_subscriptions_beside_writes() {
    let [repeatable, _] = FILES.map(|path| read_to_string(path).unwrap());
    assert!(!repeatable.contains("unknown_table"), "{}", FILES[0]);
}
