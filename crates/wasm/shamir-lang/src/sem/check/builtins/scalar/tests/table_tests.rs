//! Internal consistency of the signature table and the ledger. Exhaustiveness
//! against the registry is pinned by the host's ledger test.

use std::collections::BTreeSet;

use crate::sem::{ScalarStatus, SCALAR_LEDGER, SCALAR_SIGNATURES};

#[test]
fn signatures_are_sorted_unique_and_short() {
    let names: Vec<&str> = SCALAR_SIGNATURES.iter().map(|entry| entry.name).collect();
    assert!(names.windows(2).all(|pair| pair[0] < pair[1]), "{names:?}");
    for entry in SCALAR_SIGNATURES {
        assert!(entry.name.len() <= 64, "{}", entry.name);
        assert!(entry.name.split_once('/').is_some(), "{}", entry.name);
        assert!(!entry.params.is_empty(), "{}", entry.name);
    }
}

#[test]
fn every_name_is_listed_once() {
    let mut seen = BTreeSet::new();
    for entry in SCALAR_SIGNATURES {
        assert!(seen.insert(entry.name.to_string()), "{}", entry.name);
    }
    for group in SCALAR_LEDGER {
        assert!(!group.reason.is_empty(), "{}", group.folder);
        for name in group.names {
            let full = format!("{}/{name}", group.folder);
            assert!(seen.insert(full.clone()), "listed twice: {full}");
        }
    }
}

#[test]
fn regex_clock_and_generation_are_excluded() {
    for (folder, name) in [
        ("strings", "is_reg_match"),
        ("validate", "matches"),
        ("datetime", "now"),
        ("datetime", "age"),
        ("gen", "random"),
        ("crypto", "sha256"),
        ("value_nav", "keys"),
    ] {
        let excluded = SCALAR_LEDGER.iter().any(|group| {
            group.folder == folder
                && group.status == ScalarStatus::Excluded
                && group.names.contains(&name)
        });
        assert!(excluded, "{folder}::{name}");
    }
}
