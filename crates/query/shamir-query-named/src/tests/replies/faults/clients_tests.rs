//! One rule for every client: the Rust client asks it of the typed request and
//! this crate of the named one, and both have to be told the same. TypeScript has
//! a copy of the lists, and a test fails when one of the two changes alone.

use std::fs::read_to_string;

use serde_json::Value;
use shamir_collections::TFxSet;
use shamir_query_types::batch::refusal::codes::{
    ACTIVATION, AFTER, BEFORE, BEFORE_COMMIT, BEFORE_IN_TRANSACTION, BEFORE_WITHOUT_MIGRATION,
    EVERY, GUARDS, IN_DOUBT, MIGRATION,
};
use shamir_query_types::batch::refusal::deed::{
    ENDING_REQUESTS, OPENING_REQUESTS, READING_REQUESTS, READS, REPEATABLE, REPEATABLE_REQUESTS,
    SPENT_REQUESTS, WRITES,
};
use shamir_query_types::batch::refusal::{Effects, Outcome};
use shamir_query_types::wire::preflight::decode_db_request;
use shamir_query_types::wire::WireFaultCode;

use super::refusals::{
    batch, body, in_transaction, nested, refusal, transactional, CANCEL, CREATE, INSERT, READ,
    SUBSCRIBE,
};
use crate::server::{parse_with_draft, passes_later};
use crate::tests::cases::{
    admin, batches, ddl, filters, migrations, names_for, reads, roots, streams, writes,
};
use crate::{parse, render, Ids};

const RULES: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../docs/guide-docs/client-server-protocol-spec/request_outcome_rules.json"
);
const NODE_WRAPPER: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../client/shamir-client-node/js/wrapper.js"
);
const NODE_NUMERIC: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../client/shamir-client-node/js/numeric.js"
);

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
        if name == "BEFORE" {
            // There it has a case of its own, for a batch with a stored call.
            assert!(sources[0].contains("case 'dictionary_mismatch':"));
            assert!(theirs.insert("dictionary_mismatch"), "{name}");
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

fn rules() -> Value {
    serde_json::from_str(&read_to_string(RULES).expect("shared outcome rules"))
        .expect("valid shared outcome rules")
}

fn strings(value: &Value) -> TFxSet<String> {
    value
        .as_array()
        .expect("a list")
        .iter()
        .map(|entry| entry.as_str().expect("a string").to_owned())
        .collect()
}

fn source_set(source: &str, name: &str) -> TFxSet<String> {
    let marker = format!("const {name}");
    let (_, rest) = source
        .split_once(&marker)
        .unwrap_or_else(|| panic!("missing {name}"));
    let (_, rest) = rest
        .split_once("new Set([")
        .unwrap_or_else(|| panic!("{name} is not a set"));
    let (body, _) = rest
        .split_once("])")
        .unwrap_or_else(|| panic!("unterminated {name}"));
    body.split('\'')
        .skip(1)
        .step_by(2)
        .map(str::to_owned)
        .collect()
}

fn outcome(case: &Value) -> Outcome {
    match case["outcome"].as_str().expect("outcome word") {
        "not_applied" => Outcome::NotApplied,
        "applied" => Outcome::Applied,
        "unknown" => Outcome::Unknown,
        word => panic!("unknown outcome word: {word}"),
    }
}

#[test]
fn shared_lists_match_rust_typescript_and_node() {
    let rule_data = rules();
    let expected = strings(&rule_data["unknown_outcome_codes"]);
    let rust: TFxSet<String> = IN_DOUBT
        .iter()
        .map(|code| code.label().to_owned())
        .collect();
    let expected_rust: TFxSet<String> = expected
        .iter()
        .filter(|label| WireFaultCode::from_label(label).is_some())
        .cloned()
        .collect();
    assert_eq!(rust, expected_rust, "Rust IN_DOUBT");
    let ts: Vec<String> = FILES
        .iter()
        .map(|path| read_to_string(path).expect("TypeScript source"))
        .collect();
    assert_eq!(source_set(&ts[1], "UNKNOWN_OUTCOME_CODES"), expected);
    let node_wrapper = read_to_string(NODE_WRAPPER).expect("Node wrapper source");
    assert_eq!(source_set(&node_wrapper, "UNKNOWN_OUTCOME_CODES"), expected);

    let spent = strings(&rule_data["spent_requests"]);
    let rust_spent: TFxSet<String> = SPENT_REQUESTS.iter().map(|op| (*op).to_owned()).collect();
    assert_eq!(rust_spent, spent, "Rust SPENT_REQUESTS");
    assert_eq!(spent.len(), 2, "spent request cases");
    for op in ["change_password_verify", "add_auth_key"] {
        assert!(spent.contains(op), "rules omit spent request {op}");
        assert!(
            !Effects::of_request(op).stays_valid(WireFaultCode::ServerBusy),
            "Rust permits retrying spent request {op}"
        );
    }
    assert!(Effects::of_request("ping").stays_valid(WireFaultCode::ServerBusy));
    assert_eq!(source_set(&ts[0], "SPENT_REQUESTS"), spent);
    let node_numeric = read_to_string(NODE_NUMERIC).expect("Node numeric source");
    assert_eq!(source_set(&node_numeric, "SPENT_REQUESTS"), spent);
}

#[test]
fn shared_cases_match_the_rust_refusal_rule() {
    for case in rules()["cases"].as_array().expect("cases") {
        let name = case["name"].as_str().expect("case name");
        let request = serde_json::to_vec(&case["request"]).expect("request JSON");
        let (named, draft) = parse_with_draft(&request)
            .unwrap_or_else(|error| panic!("{name}: request did not parse: {error}"));
        assert_eq!(
            named.op(),
            case["request_kind"].as_str().expect("request kind"),
            "{name}: request kind"
        );
        let code = WireFaultCode::from_label(case["code"].as_str().expect("code"))
            .unwrap_or_else(|| panic!("{name}: unknown fault code"));
        let names_operation = case["names_operation"].as_bool().expect("names_operation");
        assert_eq!(
            Effects::of(&draft).refused(Some(code), names_operation),
            outcome(case),
            "{name}"
        );
    }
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
