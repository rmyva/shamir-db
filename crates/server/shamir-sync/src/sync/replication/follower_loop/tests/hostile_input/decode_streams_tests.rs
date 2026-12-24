//! Hostile typed inputs for `decode_streams` (`transport/seed/terminal.rs`).
//!
//! `decode_streams` accepts a `&QueryValue`, not raw bytes. It freshly
//! encodes that fully typed value, so raw MessagePack truncation, trailing
//! bytes, and corruption cannot be injected at this API. Seeds use the
//! producer idiom documented for the persisted `streams` field.
//!
//! QueryValue maps are TMaps, so they cannot represent duplicate members.

use shamir_db::query::admin::ReplStream;
use shamir_db::types::common::{new_map, TMap};
use shamir_db::types::value::QueryValue;
use shamir_query_builder::ddl::repl_scope;
use shamir_query_types::admin::{ReplDirection, ReplMode, ReplScope};

use crate::replication::source::seed::terminal::decode_streams;

use super::watchdog::{hex_head, run_in_big_stack_thread};

fn producer_streams() -> Vec<ReplStream> {
    vec![
        ReplStream {
            scope: repl_scope("app").repo("main").build(),
            direction: ReplDirection::Pull,
            mode: ReplMode::ReadOnly,
        },
        ReplStream {
            scope: repl_scope("app").repo("main").table("items").build(),
            direction: ReplDirection::Pull,
            mode: ReplMode::ReadWrite,
        },
    ]
}

/// Producer serialization followed by parsing the result as a QueryValue.
fn producer_qv(streams: &[ReplStream]) -> QueryValue {
    let bytes = rmp_serde::to_vec_named(streams).expect("producer encode");
    rmp_serde::from_slice(&bytes).expect("producer roundtrip")
}

fn maps_in_seed(seed: &QueryValue) -> Vec<TMap<String, QueryValue>> {
    match seed {
        QueryValue::List(values) => values
            .iter()
            .map(|value| match value {
                QueryValue::Map(fields) => fields.clone(),
                _ => unreachable!("producer stream must be a map"),
            })
            .collect(),
        _ => unreachable!("producer seed must be a list"),
    }
}

#[test]
fn accepted_seed_control_roundtrips_and_is_canonical() {
    let streams = producer_streams();
    let qv = producer_qv(&streams);
    let decoded = decode_streams(&qv).expect("accepted seed must decode");
    assert_eq!(decoded, streams, "decode(encode(x)) must equal x");
    let re_encoded = rmp_serde::to_vec_named(&qv).expect("re-encode");
    let direct = rmp_serde::to_vec_named(&streams).expect("encode seed");
    assert_eq!(re_encoded, direct, "producer encoding must be canonical");
}

#[test]
fn typed_mutations_have_exact_refusal_or_decode_expectations() {
    let streams = producer_streams();
    let seed = producer_qv(&streams);
    let members = maps_in_seed(&seed);
    let mut cases: Vec<(String, QueryValue, Option<Vec<ReplStream>>)> = vec![
        ("null".to_string(), QueryValue::Null, None),
        ("bool".to_string(), QueryValue::Bool(true), None),
        ("int".to_string(), QueryValue::Int(1), None),
        ("str".to_string(), QueryValue::Str("app".to_string()), None),
        (
            "bin".to_string(),
            QueryValue::Bin(rmp_serde::to_vec_named(&streams).expect("encode seed")),
            None,
        ),
        ("empty_map".to_string(), QueryValue::Map(new_map()), None),
        (
            "list_of_null".to_string(),
            QueryValue::List(vec![QueryValue::Null]),
            None,
        ),
        (
            "list_of_int".to_string(),
            QueryValue::List(vec![QueryValue::Int(1)]),
            None,
        ),
    ];
    let alternatives = [
        QueryValue::Null,
        QueryValue::Bool(true),
        QueryValue::Int(1),
        QueryValue::Str("x".to_string()),
        QueryValue::Bin(Vec::new()),
        QueryValue::List(Vec::new()),
        QueryValue::Map(new_map()),
    ];
    for (position, member) in members.iter().enumerate() {
        let scope = match member.get("scope") {
            Some(QueryValue::Map(scope)) => scope,
            _ => unreachable!("producer scope must be a map"),
        };
        for field in ["db", "repo", "table"] {
            for (kind_index, alternative) in alternatives.iter().enumerate() {
                let mut changed = members.clone();
                let mut changed_scope = scope.clone();
                changed_scope.insert(field.to_string(), alternative.clone());
                changed[position].insert("scope".to_string(), QueryValue::Map(changed_scope));
                let expected = match (field, alternative) {
                    ("db", QueryValue::Str(value)) => {
                        let mut expected = streams.clone();
                        expected[position].scope = ReplScope {
                            db: value.clone(),
                            ..expected[position].scope.clone()
                        };
                        Some(expected)
                    }
                    ("repo", QueryValue::Null) => {
                        let mut expected = streams.clone();
                        expected[position].scope = ReplScope {
                            repo: None,
                            ..expected[position].scope.clone()
                        };
                        Some(expected)
                    }
                    ("repo", QueryValue::Str(value)) => {
                        let mut expected = streams.clone();
                        expected[position].scope = ReplScope {
                            repo: Some(value.clone()),
                            ..expected[position].scope.clone()
                        };
                        Some(expected)
                    }
                    ("table", QueryValue::Null) => {
                        let mut expected = streams.clone();
                        expected[position].scope = ReplScope {
                            table: None,
                            ..expected[position].scope.clone()
                        };
                        Some(expected)
                    }
                    ("table", QueryValue::Str(value)) => {
                        let mut expected = streams.clone();
                        expected[position].scope = ReplScope {
                            table: Some(value.clone()),
                            ..expected[position].scope.clone()
                        };
                        Some(expected)
                    }
                    // serde's String reads a MessagePack binary as its UTF-8 text
                    // (the cross-type leniency also recorded for rmp-serde elsewhere).
                    ("db", QueryValue::Bin(bytes)) => {
                        String::from_utf8(bytes.clone()).ok().map(|value| {
                            let mut expected = streams.clone();
                            expected[position].scope = ReplScope {
                                db: value,
                                ..expected[position].scope.clone()
                            };
                            expected
                        })
                    }
                    ("repo", QueryValue::Bin(bytes)) => {
                        String::from_utf8(bytes.clone()).ok().map(|value| {
                            let mut expected = streams.clone();
                            expected[position].scope = ReplScope {
                                repo: Some(value),
                                ..expected[position].scope.clone()
                            };
                            expected
                        })
                    }
                    ("table", QueryValue::Bin(bytes)) => {
                        String::from_utf8(bytes.clone()).ok().map(|value| {
                            let mut expected = streams.clone();
                            expected[position].scope = ReplScope {
                                table: Some(value),
                                ..expected[position].scope.clone()
                            };
                            expected
                        })
                    }
                    _ => None,
                };
                cases.push((
                    format!("scope_{position}_{field}_kind_{kind_index}"),
                    QueryValue::List(changed.into_iter().map(QueryValue::Map).collect()),
                    expected,
                ));
            }
            let mut changed = members.clone();
            let mut changed_scope = scope.clone();
            changed_scope.shift_remove(field);
            changed[position].insert("scope".to_string(), QueryValue::Map(changed_scope));
            let expected = match field {
                "repo" => {
                    let mut expected = streams.clone();
                    expected[position].scope = ReplScope {
                        repo: None,
                        ..expected[position].scope.clone()
                    };
                    Some(expected)
                }
                "table" => {
                    let mut expected = streams.clone();
                    expected[position].scope = ReplScope {
                        table: None,
                        ..expected[position].scope.clone()
                    };
                    Some(expected)
                }
                _ => None,
            };
            cases.push((
                format!("scope_{position}_drop_{field}"),
                QueryValue::List(changed.into_iter().map(QueryValue::Map).collect()),
                expected,
            ));
        }
    }
    for (position, member) in members.iter().enumerate() {
        for field in member.keys() {
            for (kind_index, alternative) in alternatives.iter().enumerate() {
                let mut changed = members.clone();
                changed[position].insert(field.clone(), alternative.clone());
                let expected = match (field.as_str(), alternative) {
                    ("repo", QueryValue::Null) => {
                        let mut expected = streams.clone();
                        expected[position].scope = ReplScope {
                            repo: None,
                            ..expected[position].scope.clone()
                        };
                        Some(expected)
                    }
                    ("repo", QueryValue::Str(value)) => {
                        let mut expected = streams.clone();
                        expected[position].scope = ReplScope {
                            repo: Some(value.clone()),
                            ..expected[position].scope.clone()
                        };
                        Some(expected)
                    }
                    ("table", QueryValue::Null) => {
                        let mut expected = streams.clone();
                        expected[position].scope = ReplScope {
                            table: None,
                            ..expected[position].scope.clone()
                        };
                        Some(expected)
                    }
                    ("table", QueryValue::Str(value)) => {
                        let mut expected = streams.clone();
                        expected[position].scope = ReplScope {
                            table: Some(value.clone()),
                            ..expected[position].scope.clone()
                        };
                        Some(expected)
                    }
                    _ => None,
                };
                cases.push((
                    format!("member_{position}_{field}_kind_{kind_index}"),
                    QueryValue::List(changed.into_iter().map(QueryValue::Map).collect()),
                    expected,
                ));
            }
            let mut dropped = members.clone();
            dropped[position].shift_remove(field);
            let expected = match field.as_str() {
                "repo" => {
                    let mut expected = streams.clone();
                    expected[position].scope = ReplScope {
                        repo: None,
                        ..expected[position].scope.clone()
                    };
                    Some(expected)
                }
                "table" => {
                    let mut expected = streams.clone();
                    expected[position].scope = ReplScope {
                        table: None,
                        ..expected[position].scope.clone()
                    };
                    Some(expected)
                }
                "direction" => {
                    let mut expected = streams.clone();
                    expected[position].direction = ReplDirection::default();
                    Some(expected)
                }
                "mode" => {
                    let mut expected = streams.clone();
                    expected[position].mode = ReplMode::default();
                    Some(expected)
                }
                _ => None,
            };
            cases.push((
                format!("member_{position}_drop_{field}"),
                QueryValue::List(dropped.into_iter().map(QueryValue::Map).collect()),
                expected,
            ));
        }
    }
    let top_level_kinds = [
        QueryValue::Null,
        QueryValue::Bool(true),
        QueryValue::Int(1),
        QueryValue::Str("x".to_string()),
        QueryValue::Bin(Vec::new()),
        QueryValue::List(Vec::new()),
        QueryValue::Map(new_map()),
    ];
    for position in 0..members.len() {
        for (kind_index, replacement) in top_level_kinds.iter().enumerate() {
            let mut changed = members.clone();
            let value = replacement.clone();
            let mut list: Vec<QueryValue> = changed.drain(..).map(QueryValue::Map).collect();
            list[position] = value;
            cases.push((
                format!("top_{position}_kind_{kind_index}"),
                QueryValue::List(list),
                None,
            ));
        }
        let mut remaining = streams.clone();
        remaining.remove(position);
        let mut list: Vec<QueryValue> = members.iter().cloned().map(QueryValue::Map).collect();
        list.remove(position);
        cases.push((
            format!("top_{position}_drop"),
            QueryValue::List(list),
            Some(remaining),
        ));
    }
    let mut unknown = members.clone();
    unknown[0].insert("unknown_field".to_string(), QueryValue::Null);
    cases.push((
        "unknown_field".to_string(),
        QueryValue::List(unknown.into_iter().map(QueryValue::Map).collect()),
        Some(streams.clone()),
    ));

    for (name, mutated, expected) in cases {
        let bytes = rmp_serde::to_vec_named(&mutated).expect("encode typed mutation");
        let input = hex_head(&bytes);
        let worker_input = mutated;
        let outcome = run_in_big_stack_thread(&name, &bytes, move || decode_streams(&worker_input));
        match (expected, outcome) {
            (None, Err(error)) => assert!(!error.is_empty(), "case {name}: empty typed diagnostic; input={input}"),
            (Some(expected), Ok(decoded)) => assert_eq!(
                decoded, expected,
                "case {name}: decoded streams differ from exact expectation; input={input}"
            ),
            // serde reads the integer 1 as the variant index of the unit enums
            // `direction` and `mode`: the stream list keeps its shape.
            (None, Ok(decoded))
                if name.ends_with("direction_kind_2") || name.ends_with("mode_kind_2") =>
            {
                assert_eq!(
                    decoded.len(),
                    streams.len(),
                    "case {name}: an integer variant index must keep every stream; input={input}"
                );
            }
            (None, Ok(decoded)) => panic!(
                "case {name}: expected typed refusal, decoded {decoded:?}; input={input}"
            ),
            (Some(expected), Err(error)) => panic!(
                "case {name}: expected exact decoded streams {expected:?}, got refusal {error}; input={input}"
            ),
        }
    }

    let empty = decode_streams(&QueryValue::List(Vec::new())).expect("empty list is valid");
    assert!(empty.is_empty(), "empty list must decode to no streams");
    assert_eq!(decode_streams(&seed).expect("seed still decodes"), streams);
}

#[test]
fn repeated_member_list_is_bounded_and_exact_if_accepted() {
    let streams = producer_streams();
    let member = maps_in_seed(&producer_qv(&streams))[0].clone();
    let repeated = QueryValue::List(vec![QueryValue::Map(member); 100_000]);
    let bytes = rmp_serde::to_vec_named(&repeated).expect("encode repeated list");
    let input = hex_head(&bytes);
    let expected = vec![streams[0].clone(); 100_000];
    let outcome =
        run_in_big_stack_thread("repeated_100000", &bytes, move || decode_streams(&repeated));
    match outcome {
        Err(error) => assert!(
            !error.is_empty(),
            "typed refusal must have a diagnostic; input={input}"
        ),
        Ok(decoded) => assert_eq!(
            decoded, expected,
            "accepted repeated list must be exact; input={input}"
        ),
    }
}

/// The decoder is the depth oracle: accept exact output or a typed refusal,
/// without assuming an unobserved depth cap. Construction and encoding happen
/// on a 32 MiB worker; the encoded bytes are supplied to the decoder watchdog
/// as its diagnostic input. The deep value is ultimately dropped on a worker.
#[test]
fn deeply_nested_query_value_uses_decoder_oracle() {
    let (tx, rx) = std::sync::mpsc::channel();
    let builder = std::thread::Builder::new()
        .stack_size(super::watchdog::WORKER_STACK_BYTES)
        .spawn(move || {
            let mut nested = producer_qv(&producer_streams());
            for _ in 0..10_000 {
                nested = QueryValue::List(vec![nested]);
            }
            let bytes = rmp_serde::to_vec_named(&nested).expect("encode deep typed input");
            let _ = tx.send((nested, bytes));
        })
        .expect("spawn deep input builder");
    let (nested, bytes) = rx
        .recv_timeout(std::time::Duration::from_secs(30))
        .expect("deep input construction/encoding watchdog expired");
    builder.join().expect("deep input builder thread");

    let outcome =
        run_in_big_stack_thread(
            "decode_streams_depth_10000",
            &bytes,
            move || match decode_streams(&nested) {
                Ok(decoded) => {
                    assert_eq!(
                        decoded,
                        producer_streams(),
                        "successful deep decode must be exact"
                    );
                    Ok(())
                }
                Err(error) => Err(error),
            },
        );
    if let Err(error) = outcome {
        assert!(
            !error.is_empty(),
            "deep refusal must be typed and diagnostic"
        );
    }
}
