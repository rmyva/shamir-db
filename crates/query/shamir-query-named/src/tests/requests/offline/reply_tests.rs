//! The named reply as the program reads it. The JSON is what a server sends, so
//! it is written out.

use std::collections::BTreeMap;

use shamir_query_types::wire::WireFaultCode;

use super::support::rows;
use crate::json::{self, tagged, Json, Members, Place, Tagged};
use crate::tests::replies::{rendered, roots};
use crate::tests::reply_vectors::text_of;
use crate::tests::vectors_tests::{corpus, text};
use crate::{
    from_query_value, NamedErrorKind, NamedRefusal, NamedReply, NamedReplyError, Outcome,
    QueryValue,
};

fn read(text: &str) -> NamedReply {
    NamedReply::parse(text).unwrap_or_else(|error| panic!("{error}\n{text}"))
}

fn refused(text: &str) -> NamedRefusal {
    match NamedReply::parse(text) {
        Err(NamedReplyError::Refused(refusal)) => *refusal,
        other => panic!("{other:?}\n{text}"),
    }
}

/// The first place where `value` is not what `json` says.
fn difference(json: &Json, value: &QueryValue, at: &str) -> Option<String> {
    let is_same = match (tagged(json, &Place::ROOT).unwrap(), json, value) {
        (Some(Tagged::Map(map)), _, _) => return of_members(map, value, at),
        (Some(Tagged::Int(there)), _, QueryValue::Int(here)) => there == *here,
        (Some(Tagged::Uint(there)), _, QueryValue::Big(here)) => {
            there.to_string() == here.to_string()
        }
        (Some(Tagged::Float(there)), _, QueryValue::F64(here)) => there.to_bits() == here.to_bits(),
        (Some(Tagged::Bin(there)), _, QueryValue::Bin(here)) => there == *here,
        (None, Json::Object(_), _) => return of_members(json, value, at),
        (None, Json::Array(there), QueryValue::List(here)) if there.len() == here.len() => {
            let mut pairs = there.iter().zip(here).enumerate();
            return pairs.find_map(|(index, (there, here))| {
                difference(there, here, &format!("{at}[{index}]"))
            });
        }
        (None, Json::Null, QueryValue::Null) => true,
        (None, Json::Bool(there), QueryValue::Bool(here)) => there == here,
        (None, Json::Int(there), QueryValue::Int(here)) => there == here,
        (None, Json::Fraction(there), QueryValue::F64(here)) => there == here,
        (None, Json::Str(there), QueryValue::Str(here)) => there == here,
        _ => false,
    };
    (!is_same).then(|| format!("{at}: {value:?} is not {json:?}"))
}

fn of_members(json: &Json, value: &QueryValue, at: &str) -> Option<String> {
    let members = json.members().into_iter().flat_map(Members::iter);
    let members: Vec<(&str, &Json)> = members.collect();
    let fields = value.as_object();
    let Some(fields) = fields.filter(|fields| fields.len() == members.len()) else {
        return Some(format!("{at}: {value:?} has other members than {json:?}"));
    };
    members.into_iter().find_map(|(name, json)| {
        let at = format!("{at}.{name}");
        match fields.get(name) {
            Some(value) => difference(json, value, &at),
            None => Some(format!("{at} is missing")),
        }
    })
}

/// What is read of the reply of a row.
fn check(row: &Json, corpus: &Json) -> Result<(), String> {
    let written = text_of(row, corpus)?;
    let json = json::parse(&written).unwrap();
    let kind = text(&json, "kind").ok_or("the reply has no kind")?;
    let parsed = NamedReply::parse(&String::from_utf8(written).unwrap());
    let reply = match parsed {
        Ok(reply) => reply,
        Err(NamedReplyError::Refused(refusal)) => {
            let (code, outcome) = (text(&json, "code"), text(&json, "outcome"));
            let may_repeat = json.get("retryable") == Some(&Json::Bool(true));
            let is_told = Some(&*refusal.code) == code
                && Some(refusal.outcome.as_str()) == outcome
                && refusal.retryable == (may_repeat && outcome == Some("not_applied"))
                && Some(&*refusal.message) == text(&json, "message");
            let told = is_told.then_some(()).ok_or(format!("{refusal:?}"));
            return told.and(difference(&json, &refusal.reply, "$").map_or(Ok(()), Err));
        }
        Err(NamedReplyError::Unreadable(error)) => return Err(error.to_string()),
    };
    if matches!(kind, "error" | "as_of_visibility_timeout") || reply.kind() != kind {
        return Err(format!("{kind} was read as {}", reply.kind()));
    }
    let members = json.members().into_iter().flat_map(Members::iter);
    let mut members = members.map(|(name, json)| {
        let value = reply.get(name).ok_or(format!("$.{name} is missing"))?;
        difference(json, value, &format!("$.{name}")).map_or(Ok(()), Err)
    });
    members.try_for_each(|member| member)?;
    // A result is found by the alias of its operation, with a `@` or without.
    let results = json
        .get("response")
        .and_then(|response| response.get("results"));
    let results = results.and_then(Json::members).into_iter();
    for (alias, result) in results.flat_map(Members::iter) {
        let found = reply.result(&format!("@{alias}")).or(reply.result(alias));
        let found = found.ok_or(format!("there is no result {alias:?}"))?;
        let records = result.get("records").and_then(Json::as_array);
        if found.records().len() != records.unwrap_or_default().len() {
            return Err(format!("{alias:?} has {} records", found.records().len()));
        }
    }
    Ok(())
}

#[test]
fn every_reply_row_is_read() {
    let corpus = &corpus();
    let mut count = 0;
    let wrong = rows(corpus, "reply").filter_map(|(name, row)| {
        count += 1;
        let error = check(row, corpus).err()?;
        Some(format!("{name}: {error}"))
    });
    let wrong: Vec<String> = wrong.collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert!(count > 150, "only {count} replies were read");
}

/// A batch with results of every shape.
const BATCH: &str = r#"{
    "kind": "batch",
    "response": {
        "id": 1,
        "results": {
            "adults": {
                "records": [
                    {
                        "_id": "8DfbjXLth7APvt3qQPgtf",
                        "name": "Ann",
                        "age": 37,
                        "balance": {"$u64": "18446744073709551615"},
                        "rate": {"$f64": "5"},
                        "key": {"$bin": "AQID"},
                        "odd": {"$map": {"$f64": "no tag"}}
                    }
                ]
            },
            "report": {"records": [], "value": {"total": 3}},
            "later": {"records": [], "skipped": true},
            "nested": {
                "records": [],
                "value": {"found": {"records": [{"n": 1}]}}
            },
            "turns": {
                "records": [],
                "value": [
                    {"add": {"records": []}},
                    {"add": {"records": [{"n": 2}]}}
                ]
            }
        }
    }
}"#;

#[test]
fn results_by_alias_and_exact_values() {
    let reply = read(BATCH);
    let adults = reply.result("adults").unwrap();
    assert_eq!(reply.result("@adults"), Some(adults));
    assert_eq!(reply.result("nobody"), None);
    let ann = &adults.records()[0];
    assert_eq!(ann.get("name"), Some(&QueryValue::from("Ann")));
    assert_eq!(ann.get("age"), Some(&QueryValue::Int(37)));
    assert_eq!(ann.get("balance"), Some(&QueryValue::from(u64::MAX)));
    assert_eq!(ann.get("rate"), Some(&QueryValue::F64(5.0)));
    assert_eq!(ann.get("key"), Some(&QueryValue::Bin(vec![1, 2, 3])));
    let odd = [("$f64".to_owned(), QueryValue::from("no tag"))];
    let odd = QueryValue::Map(odd.into_iter().collect());
    assert_eq!(ann.get("odd"), Some(&odd));

    let total = reply.result("report").unwrap().value().unwrap();
    let total: BTreeMap<String, i64> = from_query_value(total).unwrap();
    assert_eq!(total, BTreeMap::from([("total".to_owned(), 3)]));
    assert!(reply.result("later").unwrap().is_skipped());
    assert!(!adults.is_skipped());

    let found = reply.result("nested").unwrap().nested("found").unwrap();
    assert_eq!(found.records()[0].get("n"), Some(&QueryValue::Int(1)));
    let turns = reply.result("turns").unwrap();
    let second = turns.nested_in_turn(1, "add").unwrap();
    assert_eq!(second.records()[0].get("n"), Some(&QueryValue::Int(2)));
    assert_eq!(turns.nested_in_turn(2, "add"), None);
}

#[test]
fn replies_that_are_no_batch() {
    let opened = read(
        r#"{
            "kind": "tx_opened",
            "tx_handle": {"$u64": "18446744073709551615"},
            "snapshot_version": 7
        }"#,
    );
    assert_eq!(opened.kind(), "tx_opened");
    assert_eq!(opened.number("tx_handle"), Some(u64::MAX));
    assert_eq!(opened.number("snapshot_version"), Some(7));
    assert_eq!(opened.number("kind"), None);
    let page = read(
        r#"{
            "kind": "cursor_page",
            "cursor_id": 5,
            "page": {"records": [{"n": 1}]},
            "has_more": false
        }"#,
    );
    assert_eq!(page.page().unwrap().records().len(), 1);
    assert_eq!(page.result("a"), None);
}

/// The requests about the server itself answer with replies of their own kinds.
/// These are the shared vectors.
#[test]
fn the_log_the_audit_log_and_the_metrics() {
    let answers = roots();
    let reply = |name: &str| {
        let answer = answers.iter().find(|answer| answer.name == name);
        let answer = answer.unwrap_or_else(|| panic!("no answer {name}"));
        read(&rendered(&answer.request, &answer.reply).unwrap())
    };
    let text = |value: &str| Some(QueryValue::from(value));

    let log = reply("dbresponse-read-log-ring");
    assert_eq!(log.kind(), "read_log");
    assert_eq!(log.number("ring_id"), Some(u64::MAX));
    assert_eq!(log.number("lost"), Some(3));
    let line = &log.records()[0];
    let time = QueryValue::Int(1_700_000_000_000_000_001);
    assert_eq!(line.get("time_ns"), Some(&time));
    assert_eq!(line.get("seq"), Some(&QueryValue::Int(4097)));
    assert_eq!(line.get("level").cloned(), text("warn"));

    let audit = reply("dbresponse-read-audit");
    let [changed, restored] = audit.records() else {
        panic!("{audit:?}");
    };
    let time = QueryValue::Int(1_700_000_000_000_000_004);
    assert_eq!(changed.get("time_ns"), Some(&time));
    let session = QueryValue::Bin((1..=8).collect());
    assert_eq!(changed.get("session_id_prefix"), Some(&session));
    let details = changed.get("details").unwrap();
    assert_eq!(details.get("repo").cloned(), text("main"));
    assert_eq!(restored.get("details"), Some(&QueryValue::Null));

    let metrics = reply("dbresponse-server-metrics");
    assert!(metrics.records().is_empty());
    let samples = metrics.get("samples").and_then(QueryValue::as_array);
    let samples = samples.unwrap();
    let count = samples[0].get("value").unwrap().get("counter");
    assert_eq!(count, Some(&QueryValue::Int(1 << 40)));
    let quantiles = samples[2].get("quantiles").and_then(QueryValue::as_array);
    let last = quantiles.unwrap()[1].get("value");
    assert_eq!(last, Some(&QueryValue::F64(1.0)));
}

/// A refusal with these members beside its code.
fn refusal(members: &str) -> NamedRefusal {
    refused(&format!(
        r#"{{
            "kind": "error",
            "code": "server_busy",
            "message": "Server busy"
            {members}
        }}"#
    ))
}

#[test]
fn a_refusal_says_what_is_left_and_what_helps() {
    let error = NamedReply::parse(
        r#"{
            "kind": "error",
            "code": "hmac_required",
            "message": "This operation needs a confirmation",
            "outcome": "not_applied",
            "retryable": false
        }"#,
    );
    let error = error.unwrap_err();
    assert_eq!(error.outcome(), Outcome::NotApplied);
    assert!(!error.is_retryable());
    let words = "hmac_required: This operation needs a confirmation (outcome not_applied)";
    assert_eq!(error.to_string(), words);
    let NamedReplyError::Refused(refusal) = error else {
        panic!("{error}");
    };
    assert_eq!(refusal.fault_code(), Some(WireFaultCode::HmacRequired));
    assert_eq!(refusal.reply.get("kind"), Some(&QueryValue::from("error")));
}

/// Only a request that changed nothing is repeated, and only when the server
/// says so.
#[test]
fn nothing_is_repeated_without_a_proof() {
    let cases = [
        (r#", "outcome": "not_applied", "retryable": true"#, true),
        (r#", "outcome": "not_applied", "retryable": false"#, false),
        (r#", "outcome": "not_applied""#, false),
        (r#", "outcome": "not_applied", "retryable": "yes""#, false),
    ];
    for (members, may_repeat) in cases {
        let refusal = refusal(members);
        assert_eq!(refusal.outcome, Outcome::NotApplied, "{members}");
        assert_eq!(refusal.retryable, may_repeat, "{members}");
    }
    let applied = refusal(r#", "outcome": "applied", "retryable": true"#);
    assert_eq!(applied.outcome, Outcome::Applied);
    assert!(!applied.retryable);
    // Words of a newer server, and a refusal that does not tell.
    let unknown = [
        r#", "outcome": "unknown", "retryable": true"#,
        r#", "outcome": "partly", "retryable": true"#,
        r#", "retryable": true"#,
        "",
        r#", "outcome": "not_applied", "retryable": true, "transaction": {"status": "parted"}"#,
        r#", "outcome": "not_applied", "retryable": true, "transaction": {}"#,
        // The state of the transaction says something else.
        r#", "outcome": "not_applied", "retryable": true, "transaction": {"status": "committed"}"#,
        r#", "outcome": "not_applied", "retryable": true, "transaction": {"status": "indeterminate"}"#,
        r#", "outcome": "applied", "transaction": {"status": "aborted"}"#,
    ];
    for members in unknown {
        let refusal = refusal(members);
        assert_eq!(refusal.outcome, Outcome::Unknown, "{members}");
        assert!(!refusal.retryable, "{members}");
    }
    let known = refusal(
        r#", "outcome": "not_applied", "retryable": true, "transaction": {"status": "aborted"}"#,
    );
    assert!(known.retryable);
    let newer = refused(r#"{"kind": "error", "code": "brand_new", "outcome": "not_applied"}"#);
    assert_eq!(newer.fault_code(), None);
    assert_eq!(newer.message, "brand_new");
}

/// A text that is no reply proves nothing: the request has run by then.
#[test]
fn a_reply_that_cannot_be_read() {
    let uncommitted = r#"{
        "kind": "batch",
        "response": {"results": {}, "transaction": {"status": "indeterminate"}}
    }"#;
    let receipt = r#"{
        "kind": "batch",
        "response": {"results": {"a": {"records": [], "receipt": {"status": "aborted"}}}}
    }"#;
    let nested = r#"{
        "kind": "batch",
        "response": {
            "results": {
                "a": {
                    "records": [],
                    "value": {
                        "b": {"records": [], "receipt": {"tx_id": 7, "status": "aborted"}}
                    }
                }
            }
        }
    }"#;
    let turn = r#"{
        "kind": "batch",
        "response": {
            "results": {
                "a": {
                    "records": [],
                    "value": [
                        {"b": {"records": []}},
                        {
                            "b": {
                                "records": [],
                                "receipt": {"tx_id": 7, "status": "indeterminate"}
                            }
                        }
                    ]
                }
            }
        }
    }"#;
    let cases = [
        ("", "$"),
        ("Bad gateway", "$"),
        ("[]", "$.kind"),
        (r#"{"code": "server_busy"}"#, "$.kind"),
        (r#"{"kind": "error", "message": "x"}"#, "$.code"),
        (r#"{"kind": "pong", "value": {"$new": 1}}"#, "$.value"),
        (r#"{"kind": "pong", "value": {"$bin": "="}}"#, "$.value"),
        (r#"{"kind": "tx_committed"}"#, "$.transaction.status"),
        (uncommitted, "$.response.transaction.status"),
        (receipt, "$.response.results[\"a\"].receipt.status"),
        (
            nested,
            "$.response.results[\"a\"].value[\"b\"].receipt.status",
        ),
        (
            turn,
            "$.response.results[\"a\"].value[1][\"b\"].receipt.status",
        ),
    ];
    for (text, path) in cases {
        let error = NamedReply::parse(text).unwrap_err();
        assert_eq!(error.outcome(), Outcome::Unknown, "{text}");
        assert!(!error.is_retryable(), "{text}");
        let NamedReplyError::Unreadable(error) = error else {
            panic!("{error}\n{text}");
        };
        assert!(error.path.starts_with(path), "{error}\n{text}");
        assert_ne!(error.kind, NamedErrorKind::Internal, "{error}");
    }
}

/// The place of a receipt names a long alias in short: a path that copied it for
/// every result under it would cost their product.
#[test]
fn a_long_alias_is_cut_in_the_place_of_a_receipt() {
    let alias = "a".repeat(10_000);
    let text = format!(
        r#"{{
            "kind": "batch",
            "response": {{
                "results": {{
                    "{alias}": {{
                        "records": [],
                        "receipt": {{"tx_id": 7, "status": "indeterminate"}}
                    }}
                }}
            }}
        }}"#
    );
    let NamedReplyError::Unreadable(error) = NamedReply::parse(&text).unwrap_err() else {
        panic!("the reply is unreadable");
    };
    assert!(error.path.len() < 200, "{} bytes", error.path.len());
    assert!(error.path.ends_with(".receipt.status"), "{}", error.path);
}

/// What a function returns may look like a receipt; only results are judged.
#[test]
fn a_returned_value_is_no_receipt() {
    for order in [
        r#"{"receipt": {"status": "draft"}}"#,
        r#"{"records": [], "receipt": {"status": "draft"}}"#,
        r#"{"receipt": {"tx_id": 7, "status": "draft"}}"#,
    ] {
        let reply = read(&format!(
            r#"{{
                "kind": "batch",
                "response": {{
                    "results": {{
                        "a": {{"records": [], "value": {{"order": {order}}}}}
                    }}
                }}
            }}"#
        ));
        let order = reply.result("a").unwrap().value().unwrap().get("order");
        assert!(order.unwrap().get("receipt").is_some());
    }
}

/// The expression of a schema rule is no tag: it stays what it is.
#[test]
fn a_computed_default_stays_an_expression() {
    let reply = read(
        r#"{
            "kind": "batch",
            "response": {
                "results": {
                    "a": {"records": [{"schema": [{"default": {"$fn": "NOW"}}]}]}
                }
            }
        }"#,
    );
    let schema = reply.result("a").unwrap().records()[0].get("schema");
    let rule = &schema.unwrap().as_array().unwrap()[0];
    let default = rule.get("default").unwrap();
    assert_eq!(default.get("$fn"), Some(&QueryValue::from("NOW")));
}
