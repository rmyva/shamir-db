//! Shared refused-request decisions and rule lists consumed by the clients.

use std::fs::read_to_string;

use serde_json::Value;
use shamir_collections::TFxSet;
use shamir_query_types::batch::refusal::deed::SPENT_REQUESTS;
use shamir_query_types::batch::refusal::{Effects, Outcome};
use shamir_query_types::wire::WireFaultCode;

use crate::server::parse_with_draft;

const RULES: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../docs/guide-docs/client-server-protocol-spec/request_outcome_rules.json"
);
const TS_ERRORS: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../client/shamir-client-ts/src/core/support/errors.ts"
);
const TS_REPEATABLE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../client/shamir-client-ts/src/core/client/api/repeatable.ts"
);
const NODE_WRAPPER: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../client/shamir-client-node/js/wrapper.js"
);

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

fn request_kind(case: &Value) -> &str {
    case["request_kind"].as_str().expect("request kind")
}

fn outcome(case: &Value) -> Outcome {
    Outcome::from_word(case["outcome"].as_str().expect("outcome word"))
        .expect("known outcome")
}

#[test]
fn shared_lists_match_rust_typescript_and_node() {
    let rules = rules();
    let expected = strings(&rules["unknown_outcome_codes"]);
    let rust: TFxSet<String> = shamir_query_types::batch::refusal::codes::IN_DOUBT
        .iter()
        .map(|code| code.label().to_owned())
        .collect();
    let expected_rust: TFxSet<String> = expected
        .iter()
        .filter(|label| WireFaultCode::from_label(label).is_some())
        .cloned()
        .collect();
    assert_eq!(rust, expected_rust, "Rust IN_DOUBT");

    let ts = read_to_string(TS_ERRORS).expect("TypeScript error source");
    assert_eq!(source_set(&ts, "UNKNOWN_OUTCOME_CODES"), expected);
    let node = read_to_string(NODE_WRAPPER).expect("Node wrapper source");
    assert_eq!(source_set(&node, "UNKNOWN_OUTCOME_CODES"), expected);

    let spent: TFxSet<String> = SPENT_REQUESTS.iter().map(|op| (*op).to_owned()).collect();
    assert_eq!(spent, strings(&rules["spent_requests"]));
    let ts_repeatable = read_to_string(TS_REPEATABLE).expect("TypeScript request rule source");
    let ts_repeatable = ts_repeatable.replace("\n]);\n", "]);\n");
    assert_eq!(source_set(&ts_repeatable, "SPENT_REQUESTS"), spent);
    assert_eq!(source_set(&node, "SPENT_REQUESTS"), spent);
}

#[test]
fn shared_cases_match_the_rust_refusal_rule() {
    for case in rules()["cases"].as_array().expect("cases") {
        let name = case["name"].as_str().expect("case name");
        let request = serde_json::to_vec(&case["request"]).expect("request JSON");
        let (named, draft) = parse_with_draft(&request)
            .unwrap_or_else(|error| panic!("{name}: request did not parse: {error}"));
        assert_eq!(named.op(), request_kind(case), "{name}: request kind");
        let code = WireFaultCode::from_label(case["code"].as_str().expect("code"))
            .unwrap_or_else(|| panic!("{name}: unknown fault code"));
        let names_operation = case["names_operation"]
            .as_bool()
            .expect("names_operation");
        assert_eq!(
            Effects::of(&draft).refused(Some(code), names_operation),
            outcome(case),
            "{name}"
        );
    }
}
