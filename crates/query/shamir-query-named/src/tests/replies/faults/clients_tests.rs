//! One rule for every client: the Rust client asks it of the typed request and
//! this crate of the named one, and both have to be told the same. TypeScript has
//! a copy of the lists, and a test fails when one of the two changes alone.

use std::fs::read_to_string;

use shamir_collections::TFxSet;
use shamir_query_types::batch::refusal::codes::{
    ACTIVATION, AFTER, BEFORE, BEFORE_COMMIT, BEFORE_IN_TRANSACTION, BEFORE_WITHOUT_MIGRATION,
    EVERY, GUARDS, IN_DOUBT, MIGRATION,
};
use shamir_query_types::batch::refusal::deed::{
    ENDING_REQUESTS, OPENING_REQUESTS, READING_REQUESTS, READS, REPEATABLE, REPEATABLE_REQUESTS,
    WRITES,
};
use shamir_query_types::batch::refusal::Effects;
use shamir_query_types::wire::preflight::decode_db_request;
use shamir_query_types::wire::WireFaultCode;

use super::refusals::{
    batch, body, in_transaction, nested, refusal, transactional, CANCEL, CREATE, INSERT, READ,
    SUBSCRIBE,
};
use crate::server::passes_later;
use crate::tests::cases::{
    admin, batches, ddl, filters, migrations, names_for, reads, roots, streams, writes,
};
use crate::{parse, render, Ids};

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

/// They need the leader, and the same request is refused again. The clients count
/// them as retryable, because there the caller can go to the leader.
const ONLY_IN_THE_CLIENTS: [&str; 3] = [
    "online_backup_follower_read_only",
    "read_only_replica",
    "schema_migration_follower_read_only",
];

/// The words in quotes between `from` and `to`, and what follows.
fn words<'s>(source: &'s str, from: &str, to: &str) -> Option<(Vec<&'s str>, &'s str)> {
    let (_, words) = source.split_once(from)?;
    let (words, rest) = words.split_once(to)?;
    Some((words.split('\'').skip(1).step_by(2).collect(), rest))
}

/// The words of `const NAME: ReadonlySet<string> = new Set([` ... `])`.
fn set_of<'s>(sources: &'s [String], name: &str) -> TFxSet<&'s str> {
    let words = sources.iter().find_map(|source| {
        let (_, declared) = source.split_once(&format!("const {name}: "))?;
        Some(words(declared, "([", "])")?.0)
    });
    let words = words.unwrap_or_else(|| panic!("TypeScript has no {name}"));
    words.into_iter().collect()
}

fn labels(codes: &[WireFaultCode]) -> Vec<&'static str> {
    codes.iter().map(|code| code.label()).collect()
}

#[test]
fn the_lists_are_those_of_the_typescript_client() {
    let sources = FILES.map(|path| read_to_string(path).unwrap());
    let retryable: Vec<_> = WireFaultCode::all()
        .filter(|code| passes_later(*code))
        .collect();
    for (name, ours) in [
        ("READING_REQUESTS", READING_REQUESTS.to_vec()),
        ("REPEATABLE_REQUESTS", REPEATABLE_REQUESTS.to_vec()),
        ("OPENING_REQUESTS", OPENING_REQUESTS.to_vec()),
        ("ENDING_REQUESTS", ENDING_REQUESTS.to_vec()),
        ("READS", READS.to_vec()),
        ("REPEATABLE", REPEATABLE.to_vec()),
        ("WRITES", WRITES.to_vec()),
        ("BEFORE", labels(BEFORE)),
        ("BEFORE_WITHOUT_MIGRATION", labels(BEFORE_WITHOUT_MIGRATION)),
        ("BEFORE_IN_TRANSACTION", labels(BEFORE_IN_TRANSACTION)),
        ("BEFORE_COMMIT", labels(BEFORE_COMMIT)),
        ("EVERY", labels(EVERY)),
        ("AFTER", labels(AFTER)),
        ("ACTIVATION", labels(ACTIVATION)),
        ("UNKNOWN_OUTCOME_CODES", labels(IN_DOUBT)),
        ("RETRYABLE_ERROR_CODES", labels(&retryable)),
    ] {
        let mut theirs = set_of(&sources, name);
        if name == "UNKNOWN_OUTCOME_CODES" {
            // It also has names for failures of the client itself.
            theirs.retain(|word| WireFaultCode::from_label(word).is_some());
        }
        if name == "RETRYABLE_ERROR_CODES" {
            for word in ONLY_IN_THE_CLIENTS {
                assert!(theirs.remove(word), "{name} has no {word}");
            }
        }
        let count = ours.len();
        let ours: TFxSet<&str> = ours.into_iter().collect();
        assert!(count > 1 && count == ours.len(), "{name}: {ours:?}");
        assert_eq!(ours, theirs, "{name}");
    }
}

#[test]
fn the_guards_are_those_of_the_typescript_client() {
    let source = read_to_string(FILES[0]).unwrap();
    let (_, guards) = source.split_once("const GUARDS: ").unwrap();
    let (mut guards, _) = guards.split_once("\n];").unwrap();
    let mut theirs: TFxSet<(&str, &str)> = TFxSet::default();
    while let Some((mut of, rest)) = words(guards, "of: [", "]") {
        if of.is_empty() {
            // The only one that is written as a constant.
            of.push(MIGRATION);
        }
        let (codes, rest) = words(rest, "codes: [", "]").unwrap();
        theirs.extend(
            of.iter()
                .flat_map(|op| codes.iter().map(move |code| (*op, *code))),
        );
        guards = rest;
    }
    let ours: TFxSet<(&str, &str)> = GUARDS
        .iter()
        .flat_map(|guard| {
            let codes = labels(guard.codes);
            guard
                .of
                .iter()
                .flat_map(move |op| codes.clone().into_iter().map(move |code| (*op, code)))
        })
        .collect();
    assert!(ours.len() > 50, "{ours:?}");
    assert_eq!(ours, theirs);
}

#[test]
fn a_typed_request_is_judged_like_the_named_one() {
    let mut requests: Vec<String> = [
        ddl(),
        admin(),
        migrations(),
        roots(),
        reads(),
        filters(),
        writes(),
        batches(),
        streams(),
    ]
    .into_iter()
    .flatten()
    .map(|case| case.named)
    .collect();
    for entries in [
        &[INSERT][..],
        &[READ],
        &[CREATE],
        &[CANCEL],
        &[SUBSCRIBE],
        &[INSERT, INSERT],
        &[INSERT, READ],
        &[INSERT, SUBSCRIBE],
        &[INSERT, CREATE],
        &[CREATE, SUBSCRIBE],
    ] {
        let inner = nested(&body(entries, ""));
        requests.extend([
            batch(entries),
            transactional(entries),
            in_transaction(entries),
            batch(&[&inner]),
        ]);
    }

    for request in requests {
        let named = parse(request.as_bytes()).unwrap();
        let names = names_for(named.wanted());
        let bytes = named.encode(&names).unwrap();
        let effects = Effects::of(&decode_db_request(&bytes).unwrap());
        let plan = named.reply_plan(&names);
        for code in WireFaultCode::all() {
            for names_operation in [false, true] {
                let reply = refusal(code, names_operation);
                let told = render(&plan, &reply, &Ids::new(), 0).outcome;
                let typed = effects.refused(Some(code), names_operation);
                assert_eq!(typed, told, "{code:?}\n{request}");
            }
        }
    }
}
