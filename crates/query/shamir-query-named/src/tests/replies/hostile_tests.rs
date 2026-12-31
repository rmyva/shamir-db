//! Bytes no honest server sends, and answers of the caller that do not fit: all
//! are refused with a place, none panics, and nothing is allocated because the
//! bytes only declare it.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde_json::Value;
use shamir_query_types::admin::observe::{AuditRecord, ReadAuditReply};
use shamir_query_types::read::{QueryRecord, QueryResult};
use shamir_query_types::wire::DbResponse;
use shamir_query_types::write::DVal;

use super::support::{
    batch_with, batch_with_record, by_plan, encoded, ids_for, named, object, plan_of, rendered,
    unhex, Answer,
};
use super::typed::Typed;
use super::{roots, typed};
use crate::tests::cases::{request_of, vectors, MAIN_NAMES, SECOND_NAMES};
use crate::{json, render, wanted_ids, IdNames, Ids, NamedErrorKind, ReplyPlan};

/// A read with the output slot 0.
const COLUMNS: &str = r#"{
    "from": "users",
    "select": {"items": [{"type": "field", "path": ["name"]}]}
}"#;

const PEOPLE: &str = r#"{"from": "users"}"#;

fn one(entry: &str) -> String {
    request_of(&format!("{{\"a\": {entry}}}"))
}

/// Requests and replies of all cases.
fn all() -> Vec<(&'static str, String, Vec<u8>)> {
    let roots = roots().into_iter().map(|answer| {
        let Answer {
            name,
            request,
            reply,
            ..
        } = answer;
        (name, request, reply)
    });
    let typed = typed().into_iter();
    let typed = typed.map(|typed| (typed.name, one(typed.entry), typed.reply));
    roots.chain(typed).collect()
}

/// The request and the whole reply for a vector with these bytes. `typed` are
/// the cases of the typed replies.
fn wrapped(vector: &Value, bytes: &str, typed: &[Typed]) -> Option<(String, Vec<u8>)> {
    let bytes = unhex(bytes);
    match vector["type"].as_str()? {
        "DbResponse" => Some((one(PEOPLE), bytes)),
        "TypedReplyDto" | "QueryRecord" => {
            // The operation whose reply has this number, else a read.
            let typed = typed.iter().find(|typed| {
                let known = typed.reply.get(13..15);
                known.is_some() && known == bytes.get(..2)
            });
            let projection =
                vector["name"].as_str()?.contains("projection") || bytes.starts_with(&[0x81, 0x17]);
            let entry = match typed {
                Some(typed) => typed.entry,
                None if projection => COLUMNS,
                None => PEOPLE,
            };
            Some((one(entry), batch_with_record(&bytes)))
        }
        _ => None,
    }
}

/// What the codec refuses this crate refuses too.
#[test]
fn the_shared_vectors_that_are_refused() {
    let typed = typed();
    let mut checked = 0;
    for vector in vectors() {
        let (Some("reject"), Some(bytes)) = (vector["kind"].as_str(), vector["hex"].as_str())
        else {
            continue;
        };
        let Some((request, reply)) = wrapped(vector, bytes, &typed) else {
            continue;
        };
        let name = &vector["name"];
        match rendered(&request, &reply) {
            Err(error) => assert_eq!(error.kind, NamedErrorKind::Shape, "{name}: {error}"),
            Ok(text) => panic!("{name} is accepted: {text}"),
        }
        checked += 1;
    }
    assert!(checked > 100, "{checked} vectors");
}

/// Members of a newer server change nothing.
#[test]
fn the_shared_vectors_with_unknown_members() {
    let typed = typed();
    let mut checked = 0;
    for vector in vectors() {
        let Some(canonical) = vector["canonicalHex"].as_str() else {
            continue;
        };
        let newer = vector["hex"].as_str().unwrap();
        let (Some((request, newer)), Some((_, reply))) = (
            wrapped(vector, newer, &typed),
            wrapped(vector, canonical, &typed),
        ) else {
            continue;
        };
        let plan = plan_of(&request);
        let name = &vector["name"];
        let text = |reply| by_plan(&plan, reply).unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!(text(&newer), text(&reply), "{name}");
        checked += 1;
    }
    assert!(checked > 25, "{checked} vectors");
}

#[test]
fn every_reply_that_is_cut_off() {
    for (name, request, reply) in all() {
        let plan = plan_of(&request);
        for end in 0..reply.len() {
            let text = by_plan(&plan, &reply[..end]);
            assert!(text.is_err(), "{name}, {end} bytes: {text:?}");
        }
        let mut longer = reply;
        longer.push(0xc0);
        assert!(by_plan(&plan, &longer).is_err(), "{name}, a byte more");
    }
}

/// One wrong byte is refused, or what comes out is still sound JSON.
#[test]
fn every_byte_changed() {
    for (name, request, mut reply) in all() {
        let plan = plan_of(&request);
        for at in 0..reply.len() {
            let byte = reply[at];
            // Another value, another type, a map of a declared length, nil.
            for other in [byte ^ 1, byte ^ 0x80, 0xdf, 0xc0] {
                reply[at] = other;
                if let Ok(text) = by_plan(&plan, &reply) {
                    json::parse(text.as_bytes())
                        .unwrap_or_else(|error| panic!("{name}, byte {at}: {error}\n{text}"));
                }
            }
            reply[at] = byte;
        }
    }
}

/// `{3: {0: {0: 1, 1: {0: {1: ...` with a value of a declared length that is
/// not there, in every form a length has.
#[test]
fn declared_lengths_that_are_not_there() {
    let records = [
        "ddffffffff",
        "dcffff",
        "dfffffffff",
        // {24: {0: ..}}, {22: {0: ..}} and {21: {0: ..}}
        "9181188100dbffffffff",
        "9181188100c6ffffffff",
        "9181188100c9ffffffff02",
        "9181188100ddffffffff",
        "9181168100c6ffffffff",
        "9181168100c405dfffffffff",
        "9181158100ddffffffff",
    ];
    let plan = plan_of(&one(PEOPLE));
    for records in records {
        let reply = unhex(&format!("810381008400010181008101{records}"));
        let error = by_plan(&plan, &reply).unwrap_err();
        assert_eq!(error.kind, NamedErrorKind::Shape, "{records}: {error}");
        assert!(error.path.starts_with("$.response.results.a"), "{error}");
    }
}

fn nested(levels: usize) -> Vec<u8> {
    let mut value = vec![0x91; levels];
    value.push(0xc0);
    value
}

#[test]
fn values_nested_too_deeply() {
    let plan = plan_of(&one(PEOPLE));
    let result = |levels| {
        // {24: {0: value}}
        let mut record = unhex("81188100");
        record.extend(nested(levels));
        batch_with_record(&record)
    };
    // The record itself stands five levels deep.
    assert!(by_plan(&plan, &result(200)).is_ok());
    for levels in [256, 1_000, 1_000_000] {
        let error = by_plan(&plan, &result(levels)).unwrap_err();
        assert_eq!(error.kind, NamedErrorKind::Limit, "{levels}: {error}");
    }
    // An unknown member is passed over, however deep it is.
    let mut record = unhex("81188209");
    record.extend(nested(1_000_000));
    record.extend([0, 7]);
    let text = by_plan(&plan, &batch_with_record(&record)).unwrap();
    assert!(text.contains(r#""records":[7]"#), "{text}");
}

/// The details of an audit record with these bytes, as the caller gets them.
fn details(bytes: Vec<u8>) -> Value {
    let record = AuditRecord {
        seq: 1,
        time_ns: 2,
        event: "alter_repo".to_owned(),
        transport: "tcp".to_owned(),
        user: "alice".to_owned(),
        ip_subnet: String::new(),
        session_id_prefix: Vec::new(),
        result: "ok".to_owned(),
        details: bytes,
    };
    let reply = DbResponse::ReadAudit(ReadAuditReply {
        records: vec![record],
        ..ReadAuditReply::default()
    });
    let mut reply = named(&one(r#"{"read_audit": true}"#), &encoded(&reply)).unwrap();
    reply["records"][0]["details"].take()
}

#[test]
fn details_that_are_one_value_are_unpacked() {
    for (bytes, expected) in [
        ("c0", "null"),
        ("a27573", r#""us""#),
        // {"repo": "main", "age": 7}: names, whatever a dictionary has.
        (
            "82a47265706fa46d61696ea361676507",
            r#"{"repo": "main", "age": 7}"#,
        ),
        // {"a": [1.5, -1, h'01']}
        (
            "81a16193cb3ff8000000000000ffc40101",
            r#"{"a": [1.5, -1, {"$bin": "AQ"}]}"#,
        ),
        ("cfffffffffffffffff", r#"{"$u64": "18446744073709551615"}"#),
        // {"$fn": 1} would read as an expression.
        ("81a324666e01", r#"{"$map": {"$fn": 1}}"#),
    ] {
        assert_eq!(details(unhex(bytes)), object(expected), "{bytes}");
    }
}

#[test]
fn details_that_are_no_single_value_stay_bytes() {
    let mut all: Vec<Vec<u8>> = [
        // Nothing, a byte without a meaning, two values, a map that is cut off.
        "",
        "c1",
        "0102",
        "81a161",
        // A number for a key, a key twice, an extension.
        "810102",
        "82a16101a16102",
        "d40100",
    ]
    .map(unhex)
    .into();
    all.push(nested(300));
    all.push(nested(100_000));
    for bytes in all {
        let text = URL_SAFE_NO_PAD.encode(&bytes);
        assert_eq!(details(bytes), object(&format!(r#"{{"$bin": "{text}"}}"#)));
    }
}

/// The nodes of a tree hold nodes: the depth ends that, not the stack.
#[test]
fn a_tree_nested_too_deeply() {
    let mut nodes = Vec::new();
    for _ in 0..1_000 {
        // {0: "a", 1: "b", 2: 0, 6: 0, 7: false, 8: [...]}
        nodes.extend(unhex("8600a16101a1620200060007c20891"));
    }
    nodes.extend(unhex("8500a16101a1620200060007c2"));
    // {16: {0: 0, 1: {0: node, 1: [], 2: {0: [], 1: []}}}}
    let mut record = unhex("8110820000018300");
    record.extend(nodes);
    record.extend(unhex("0190028200900190"));
    let plan = plan_of(&one(r#"{"access_tree": true}"#));
    let error = by_plan(&plan, &batch_with_record(&record)).unwrap_err();
    assert_eq!(error.kind, NamedErrorKind::Limit, "{error}");
}

#[test]
fn the_size_of_the_text_is_bounded() {
    // Bytes, an escaped text, a tag and a map that becomes `$map` at its end.
    let fields = [
        ("name", DVal::String("\"\u{1}\"".to_owned())),
        ("age", DVal::Uint(u64::MAX)),
        ("body", DVal::Binary(vec![7; 40])),
    ];
    let fields = fields.map(|(name, value)| (MAIN_NAMES.field(name), value));
    let look = [(MAIN_NAMES.field("$fn"), DVal::Null)];
    let look = (
        MAIN_NAMES.field("tags"),
        DVal::Map(look.into_iter().collect()),
    );
    let row = DVal::Map(fields.into_iter().chain([look]).collect());
    let reply = batch_with(QueryResult::records_only(vec![QueryRecord::Full(
        row, None,
    )]));
    let plan = plan_of(&one(PEOPLE));
    let ids = ids_for(&wanted_ids(&plan, &reply).unwrap());
    let text = by_plan(&plan, &reply).unwrap();
    assert!(text.contains(r#"{"$map":{"$fn":null}}"#), "{text}");
    for limit in 0..text.len() {
        let error = render(&plan, &reply, &ids, limit).text.unwrap_err();
        assert_eq!(error.kind, NamedErrorKind::Limit, "{limit}: {error}");
        assert!(error.message.contains(&limit.to_string()), "{error}");
    }
    let exact = render(&plan, &reply, &ids, text.len()).text.unwrap();
    assert_eq!(exact, text.as_bytes());
}

/// Two reads, of `main` and of `second`, and a row of each.
fn two_repositories() -> (ReplyPlan, Vec<u8>) {
    let plan = plan_of(&request_of(
        r#"{
            "a": {"from": "users"},
            "b": {"from": ["second", "users"]}
        }"#,
    ));
    // {3: {0: {0: 1, 1: {0: {1: [{22: ..}]}, 1: {1: [{22: ..}]}}, 2: [], 4: 5}}}
    let row = |field: u64| {
        let key = match field {
            0..=255 => vec![field as u8],
            _ => field.to_le_bytes().to_vec(),
        };
        let mut fields = vec![0x81, 0xc4, key.len() as u8];
        fields.extend(key);
        fields.push(0xc0);
        let mut row = vec![0x81, 1, 0x91, 0x81, 22, 0x81, 0, 0xc4, fields.len() as u8];
        row.extend(fields);
        row
    };
    let mut reply = unhex("81038100840001018200");
    reply.extend(row(MAIN_NAMES.id("age").unwrap()));
    reply.push(1);
    reply.extend(row(SECOND_NAMES.id("age").unwrap()));
    reply.extend(unhex("02900405"));
    (plan, reply)
}

#[test]
fn the_ids_that_are_asked_for() {
    let (plan, reply) = two_repositories();
    let wanted = wanted_ids(&plan, &reply).unwrap();
    let asked: Vec<_> = wanted.repos.iter().collect();
    let [(main, of_main), (second, of_second)] = asked[..] else {
        panic!("{asked:?}");
    };
    assert_eq!((main.as_str(), second.as_str()), ("main", "second"));
    assert_eq!(of_main.incarnation, Some(MAIN_NAMES.incarnation()));
    assert_eq!(of_second.incarnation, Some(SECOND_NAMES.incarnation()));
    assert_eq!(of_main.ids.iter().copied().collect::<Vec<_>>(), [3]);
    let far = SECOND_NAMES.id("age").unwrap();
    assert_eq!(of_second.ids.iter().copied().collect::<Vec<_>>(), [far]);
}

/// A number never stands in the place of a name.
#[test]
fn names_that_were_not_given() {
    let (plan, reply) = two_repositories();
    let main = || IdNames::new(MAIN_NAMES.incarnation(), [(3, "age".to_owned())]);
    let far = SECOND_NAMES.id("age").unwrap();
    let nines = "09".repeat(16);
    let refused = |second: Option<IdNames>, kind: NamedErrorKind, parts: &[&str]| {
        let mut ids = Ids::new();
        ids.insert("main", main());
        if let Some(second) = second {
            ids.insert("second", second);
        }
        let error = render(&plan, &reply, &ids, 1 << 10).text.unwrap_err();
        assert_eq!(error.kind, kind, "{error}");
        assert_eq!(error.path, "$.response.results.b.records[0]", "{error}");
        for part in parts {
            assert!(error.message.contains(part), "{part}: {error}");
        }
    };
    let id = far.to_string();
    // Both may be there when the dictionary is read again.
    let missing = NamedErrorKind::Name;
    refused(None, missing, &["second", &id, &nines]);
    let empty = IdNames::new(SECOND_NAMES.incarnation(), []);
    refused(Some(empty), missing, &["second", &id, &nines]);
    // The dictionary was replaced after the request: no reading helps.
    let name = [(far, "age".to_owned())];
    let foreign = IdNames::new([5; 16], name.clone());
    let parts = ["second", &id, &nines, &"05".repeat(16)];
    refused(Some(foreign), NamedErrorKind::Replaced, &parts);

    let mut ids = Ids::new();
    ids.insert("main", main());
    ids.insert("second", IdNames::new(SECOND_NAMES.incarnation(), name));
    assert!(render(&plan, &reply, &ids, 1 << 10).text.is_ok());
}

#[test]
fn a_reply_to_another_request() {
    let (_, reply) = two_repositories();
    for (request, expected) in [
        (one(PEOPLE), "operation slot 1"),
        (r#"{"op": "ping"}"#.to_owned(), "no batch"),
    ] {
        let error = rendered(&request, &reply).unwrap_err();
        assert_eq!(error.kind, NamedErrorKind::Shape, "{error}");
        assert!(error.message.contains(expected), "{error}");
    }
}

/// `fetch_next` names no table, so its rows need the plan of the cursor.
#[test]
fn the_pages_of_a_cursor() {
    let next = plan_of(r#"{"op": "fetch_next", "cursor_id": 5}"#);
    let cursor = plan_of(
        r#"{
            "op": "create_cursor",
            "query_version": 5,
            "db": "app",
            "query": {"from": "users"},
            "page_size": 2
        }"#,
    );
    // {22: {0: 5, 1: {1: rows}, 2: false}}
    let page = |rows: &str| unhex(&format!("8116830005018101{rows}02c2"));
    // A `fetch_next` does not name the database either.
    assert_eq!((next.db(), cursor.db()), (None, Some("app")));
    let empty = r#"{"kind":"cursor_page","cursor_id":5,"page":{"records":[]},"has_more":false}"#;
    assert_eq!(by_plan(&next, &page("90")).unwrap(), empty);
    let row = page("9181168100c40581c40103c0");
    let error = by_plan(&next, &row).unwrap_err();
    assert!(error.message.contains("opened its cursor"), "{error}");
    let text = by_plan(&cursor, &row).unwrap();
    assert!(text.contains(r#""records":[{"age":null}]"#), "{text}");
}
