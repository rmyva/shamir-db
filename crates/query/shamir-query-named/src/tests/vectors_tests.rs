//! Bytes this crate did not make: the shared vectors of the wire dictionary and
//! the corpus the TypeScript client writes of its own requests. The corpus has
//! no rows yet (#2833), so nothing here compares the port with TypeScript.
//!
//! `named_vectors.json`: `request` rows give bytes, `refused` rows a place,
//! `reply` rows the text for the bytes. A dictionary is
//! `{repo: {incarnation: hex, fields: {id: name}}}`.

use std::fs::read_to_string;

use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::wire::preflight::decode_db_request;

use super::cases::{hex, request_of, vector_hex};
use super::reply_vectors;
use crate::json::{self, Json};
use crate::{parse, NamedErrorKind, Names, RepoNames, Wanted};

/// The corpus; a missing file fails. The reader keeps the order of the members,
/// which numbers the operations.
fn corpus() -> Json {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../docs/guide-docs/client-server-protocol-spec/named_vectors.json"
    );
    json::parse(read_to_string(path).unwrap().as_bytes()).unwrap()
}

pub(super) fn list<'j>(json: &'j Json, member: &str) -> &'j [Json] {
    json.get(member).and_then(Json::as_array).unwrap()
}

pub(super) fn text<'j>(json: &'j Json, member: &str) -> Option<&'j str> {
    json.get(member).and_then(Json::as_str)
}

pub(super) fn unhex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&text[at..at + 2], 16).unwrap())
        .collect()
}

/// The dictionaries a row is made with.
pub(super) fn dictionary_of<'j>(row: &Json, corpus: &'j Json) -> &'j Json {
    let dictionary = text(row, "dictionary").unwrap_or("full");
    let dictionaries = corpus.get("dictionaries").unwrap();
    dictionaries.get(dictionary).unwrap()
}

pub(super) fn names_of(dictionary: &Json) -> Names {
    let mut names = Names::new();
    for (repo, entry) in dictionary.members().unwrap().iter() {
        let incarnation = unhex(text(entry, "incarnation").unwrap());
        let fields = entry.get("fields").and_then(Json::members).unwrap();
        let ids = fields
            .iter()
            .map(|(id, name)| (name.as_str().unwrap().to_owned(), id.parse().unwrap()));
        names.insert(
            repo,
            RepoNames::new(incarnation.try_into().unwrap(), ids.collect::<Vec<_>>()),
        );
    }
    names
}

/// The text of a value, its members in their order.
pub(super) fn render(json: &Json) -> String {
    let string = |text: &String| serde_json::to_string(text).unwrap();
    match json {
        Json::Null => "null".to_owned(),
        Json::Bool(value) => value.to_string(),
        Json::Int(value) => value.to_string(),
        Json::Fraction(value) | Json::Whole(value) => format!("{value:?}"),
        Json::Str(text) => string(text),
        Json::Array(items) => {
            let items: Vec<String> = items.iter().map(render).collect();
            format!("[{}]", items.join(","))
        }
        Json::Object(entries) => {
            let entries: Vec<String> = entries
                .iter()
                .map(|(name, value)| format!("{}:{}", string(name), render(value)))
                .collect();
            format!("{{{}}}", entries.join(","))
        }
    }
}

/// What is wrong with a row; the corpus may leave out the `$.` of a place.
fn judge(row: &Json, corpus: &Json) -> Result<(), String> {
    let named = render(row.get("named").ok_or("the row has no named form")?);
    match text(row, "kind") {
        Some("request") => {
            let names = names_of(dictionary_of(row, corpus));
            let bytes = parse(named.as_bytes())
                .and_then(|request| request.encode(&names))
                .map_err(|error| format!("refused: {error}"))?;
            let expected = text(row, "hex").ok_or("the row has no bytes")?;
            if hex(&bytes) == expected {
                Ok(())
            } else {
                Err(format!("{} is not {expected}", hex(&bytes)))
            }
        }
        Some("refused") => {
            let place = text(row, "place").ok_or("the row has no place")?;
            let place = place.strip_prefix("$.").unwrap_or(place);
            match parse(named.as_bytes()) {
                Err(error) if error.path.strip_prefix("$.") == Some(place) => Ok(()),
                Err(error) => Err(format!("refused, but not at {place}: {error}")),
                Ok(_) => Err("accepted".to_owned()),
            }
        }
        Some("reply") => reply_vectors::judge(row, corpus),
        kind => Err(format!("a row of the kind {kind:?} is not judged")),
    }
}

/// The strict form: every row is right, and requests are among them.
fn judge_all(corpus: &Json) -> Result<(), String> {
    let rows = list(corpus, "vectors");
    let wrong: Vec<String> = rows
        .iter()
        .filter_map(|row| {
            let error = judge(row, corpus).err()?;
            Some(format!("{}: {error}", text(row, "name").unwrap_or("?")))
        })
        .collect();
    if !wrong.is_empty() {
        return Err(wrong.join("\n"));
    }
    let requests = rows
        .iter()
        .filter(|row| text(row, "kind") == Some("request"));
    match requests.count() {
        0 => Err("no request was compared".to_owned()),
        _ => Ok(()),
    }
}

/// Without rows this compares NOTHING with TypeScript, and passes only until
/// #2833 lands. The first row turns the strict form on; the name then goes.
#[test]
fn typescript_corpus_is_empty_until_2833_and_judged_strictly_after() {
    let corpus = corpus();
    if list(&corpus, "vectors").is_empty() {
        eprintln!("named_vectors.json is EMPTY: no request of the TypeScript client was compared");
        return;
    }
    assert_eq!(judge_all(&corpus), Ok(()));
}

/// Rows of the builder matrix that are refused, and where. They hold what the
/// Rust types used to write by name, or miss a member the client now writes.
const REFUSED: [(&str, &str); 4] = [
    ("batch_rust", "$.batch.result_encoding"),
    (
        "for_each_rust",
        "$.batch.queries.a.for_each.result_encoding",
    ),
    ("sub_batch_rust", "$.batch.queries.a.batch.result_encoding"),
    (
        "subscribe_default_ts",
        "$.batch.queries.a.subscribe[0].events",
    ),
];

/// Ids for whatever names a request asks for.
fn numbered(wanted: &Wanted) -> Names {
    let mut names = Names::new();
    for (repo, fields) in &wanted.repos {
        let ids: Vec<(String, u64)> = fields.keys().cloned().zip(1..).collect();
        names.insert(repo.clone(), RepoNames::new([1; 16], ids));
    }
    names
}

/// The named requests both builders are held to are requests the server takes.
#[test]
fn requests_of_the_builder_matrix() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../shamir-query-builder/tests/fixtures/wire_ops_matrix.json"
    );
    let rows = json::parse(read_to_string(path).unwrap().as_bytes()).unwrap();
    for row in rows.as_array().unwrap() {
        let name = text(row, "name").unwrap();
        let wire = row.get("wire").unwrap();
        let named = match wire.get("queries") {
            Some(_) => format!(
                r#"{{"op": "execute", "query_version": 5, "db": "app", "batch": {}}}"#,
                render(wire)
            ),
            None => request_of(&format!(r#"{{"a": {}}}"#, render(wire))),
        };
        let result =
            parse(named.as_bytes()).and_then(|request| request.encode(&numbered(request.wanted())));
        if let Some((_, place)) = REFUSED.iter().find(|(known, _)| *known == name) {
            assert_eq!(result.unwrap_err().path, *place, "{name}");
            continue;
        }
        let bytes = result.unwrap_or_else(|error| panic!("{name}: {error}"));
        let decoded = decode_db_request(&bytes)
            .unwrap_or_else(|error| panic!("{name}: the server refuses it: {error}"));
        let again = wire_encode(&decoded).unwrap();
        assert_eq!(hex(&bytes), hex(&again), "{name}: not canonical");
    }
}

/// A complete request of the wire dictionary: a renamed column, ordered by.
#[test]
fn the_worked_request_of_the_dictionary() {
    let named = r#"{
        "op": "execute",
        "query_version": 5,
        "db": "d",
        "batch": {
            "id": 1,
            "return_all": true,
            "queries": {
                "places": {
                    "from": "t",
                    "select": {
                        "items": [
                            {"type": "field", "path": ["address", "city"], "alias": "place"}
                        ]
                    },
                    "where": {"op": "eq", "field": ["active"], "value": true},
                    "order_by": {
                        "items": [{"field": ["place"], "direction": "desc"}]
                    }
                }
            }
        }
    }"#;
    let ids = [("address", 17), ("city", 300), ("active", 9)];
    let ids = ids.map(|(name, id)| (name.to_owned(), id));
    let incarnation = std::array::from_fn(|index| index as u8);
    let mut names = Names::new();
    names.insert("main", RepoNames::new(incarnation, ids));

    let request = parse(named.as_bytes()).unwrap();
    assert!(!request.wanted().repos["main"].contains_key("place"));
    assert_eq!(
        hex(&request.encode(&names).unwrap()),
        vector_hex("worked-select-address-city-place-order-slot")
    );
}

/// The corpus runner itself: it judges a right row, a wrong one, a refusal, and
/// a corpus that compares nothing.
#[test]
fn the_runner_judges_a_row() {
    let request = request_of(
        r#"{
            "a": {"insert_into": "users", "values": [{"n": 7}]}
        }"#,
    );
    let mut names = Names::new();
    names.insert("main", RepoNames::new([7; 16], [("n".to_owned(), 1)]));
    let bytes = parse(request.as_bytes()).unwrap().encode(&names).unwrap();
    // The shared vector `insertop-records-idmsgpack` is this very operation.
    assert!(hex(&bytes).contains(&vector_hex("insertop-records-idmsgpack")));

    let corpus = |kind: &str, bytes: &str, place: &str| {
        let text = format!(
            r#"{{
                "dictionaries": {{
                    "full": {{
                        "main": {{
                            "incarnation": "07070707070707070707070707070707",
                            "fields": {{"1": "n"}}
                        }}
                    }}
                }},
                "vectors": [
                    {{
                        "name": "row",
                        "kind": "{kind}",
                        "named": {request},
                        "hex": "{bytes}",
                        "place": "{place}"
                    }}
                ]
            }}"#
        );
        judge_all(&json::parse(text.as_bytes()).unwrap())
    };
    assert_eq!(corpus("request", &hex(&bytes), ""), Ok(()));
    assert!(corpus("request", "00", "").is_err());
    assert!(corpus("refused", "", "$.batch").is_err());
    assert!(corpus("requests", &hex(&bytes), "").is_err());
    for vectors in ["[]", r#"[{"name": "row", "kind": "reply", "named": {}}]"#] {
        let text = format!(r#"{{"dictionaries": {{}}, "vectors": {vectors}}}"#);
        let nothing = json::parse(text.as_bytes()).unwrap();
        assert!(judge_all(&nothing).is_err(), "{vectors}");
    }
}

#[test]
fn names_without_a_dictionary_are_refused() {
    let request = request_of(r#"{"a": {"insert_into": "users", "values": [{"n": 7}]}}"#);
    let request = parse(request.as_bytes()).unwrap();
    let error = request.encode(&Names::new()).unwrap_err();
    assert_eq!(error.kind, NamedErrorKind::Name);
}
