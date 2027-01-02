//! Which names a request asks for, and what becomes of one nobody has written.

use shamir_query_types::batch::BatchRequest;
use shamir_query_types::filter::Filter;
use shamir_query_types::read::FieldTarget;
use shamir_query_types::wire::preflight::decode_db_request;
use shamir_query_types::wire::DbRequest;
use shamir_types::core::interner::Interner;

use crate::tests::cases::{names_for, request_of, SECOND};
use crate::{parse, parse_with_draft, NamedErrorKind, NamedRequest, Names, RepoNames};

fn request(queries: &str) -> NamedRequest {
    parse(request_of(queries).as_bytes()).unwrap_or_else(|error| panic!("{error}"))
}

/// `repo: name use, ...` per repository, in the order of the scope table.
fn asked(request: &NamedRequest) -> Vec<String> {
    let mut out = Vec::new();
    for (repo, names) in &request.wanted().repos {
        let mut names: Vec<String> = names
            .iter()
            .map(|(name, usage)| format!("{name} {usage:?}"))
            .collect();
        names.sort();
        out.push(format!("{repo}: {}", names.join(", ")));
    }
    out
}

fn batch_of(bytes: &[u8]) -> BatchRequest {
    match decode_db_request(bytes).unwrap() {
        DbRequest::Execute { batch, .. } => batch,
        other => panic!("not a batch: {other:?}"),
    }
}

/// Dictionaries without a single name.
fn empty(repos: &[&str]) -> Names {
    let mut names = Names::new();
    for repo in repos {
        names.insert(*repo, RepoNames::new([3; 16], []));
    }
    names
}

#[test]
fn a_request_that_only_reads_asks_to_read() {
    let request = request(
        r#"{
            "a": {
                "from": ["second", "t"],
                "where": {"op": "eq", "field": ["x", "y"], "value": {"$ref": "z"}},
                "order_by": {"items": [{"field": "w"}]}
            },
            "b": {"from": "t"}
        }"#,
    );
    assert_eq!(
        asked(&request),
        ["second: w Read, x Read, y Read, z Read", "main: "]
    );
}

/// Each operation is judged by itself: a read beside a write registers nothing.
#[test]
fn only_an_operation_that_writes_asks_to_register() {
    let request = request(
        r#"{
            "a": {"from": "t", "where": {"op": "exists", "field": ["x"]}},
            "b": {
                "batch": {
                    "id": 1,
                    "queries": {
                        "c": {
                            "insert_into": ["second", "t"],
                            "values": [{"n": {"m": 1}, "f": {"$fn": {"name": "F", "args": [{"$ref": "r"}]}}}]
                        }
                    }
                }
            }
        }"#,
    );
    assert_eq!(
        asked(&request),
        ["main: x Read", "second: f Write, m Write, n Write, r Write"]
    );
}

/// A name that is read by one operation and written by another has to exist,
/// in whatever order they stand.
#[test]
fn a_name_that_is_read_and_written_is_registered() {
    let read = r#"{"from": "t", "where": {"op": "exists", "field": ["x"]}}"#;
    let write = r#"{"insert_into": "t", "values": [{"x": 1}]}"#;
    for (first, second) in [(read, write), (write, read)] {
        let request = request(&format!(r#"{{"a": {first}, "b": {second}}}"#));
        assert_eq!(asked(&request), ["main: x Write"]);
    }
}

/// The condition `when` belongs to the repository of its operation, and to
/// `main` where the operation names none. It is only compared.
#[test]
fn names_of_a_condition_belong_to_the_operation() {
    let request = request(
        r#"{
            "a": {
                "insert_into": ["second", "t"],
                "values": [{"n": 1}],
                "when": {"op": "exists", "field": ["x"]}
            },
            "b": {
                "drop_user": "bob",
                "when": {"op": "exists", "field": ["y"]}
            }
        }"#,
    );
    assert_eq!(asked(&request), ["second: n Write, x Read", "main: y Read"]);
}

/// As an expression a map has no names of its own, with `$map` it is data and
/// its keys are fields.
#[test]
fn keys_of_a_map_that_looks_like_an_expression() {
    let asked_by = |value: &str| {
        asked(&request(&format!(
            r#"{{
                "adults": {{"from": "t"}},
                "a": {{"update": "t", "set": {{"x": {value}}}}}
            }}"#
        )))
    };
    assert_eq!(
        asked_by(r#"{"$query": "adults", "path": "[0].name"}"#),
        ["main: name Write, x Write"]
    );
    assert_eq!(
        asked_by(r#"{"$map": {"$query": "adults", "path": "[0].name"}}"#),
        ["main: $query Write, path Write, x Write"]
    );
    assert_eq!(
        asked_by(r#"{"$map": {"$fn": "f", "note": 1}}"#),
        ["main: $fn Write, note Write, x Write"]
    );
}

/// A write that names what no dictionary takes is refused before anything is
/// registered; a read registers nothing and may ask for any name.
#[test]
fn names_no_dictionary_takes() {
    let of_bytes = |count: usize| "n".repeat(count);
    let names = [
        String::new(),
        "*".to_owned(),
        "**".to_owned(),
        "a\0b".to_owned(),
        " ".to_owned(),
        "$fn".to_owned(),
        of_bytes(256),
        of_bytes(257),
        // Two bytes each: the limit is one of bytes.
        "\u{e9}".repeat(128),
        "\u{e9}".repeat(129),
    ];
    for name in names {
        let text = serde_json::to_string(&name).unwrap();
        let write = request_of(&format!(
            r#"{{"a": {{"insert_into": "t", "values": [{{"$map": {{{text}: 1, "y": 1}}}}]}}}}"#
        ));
        let refusal = parse(write.as_bytes()).err();
        let taken = Interner::validate_registration_name(&name).is_ok();
        assert_eq!(refusal.is_none(), taken, "{name:?}: {refusal:?}");
        if let Some(error) = refusal {
            assert_eq!(error.kind, NamedErrorKind::Shape, "{error}");
            assert!(error.message.contains("cannot name a field"), "{error}");
        }

        let read = request_of(&format!(
            r#"{{"a": {{"from": "t", "where": {{"op": "exists", "field": [{text}]}}}}}}"#
        ));
        let read = parse(read.as_bytes()).unwrap();
        assert!(read.wanted().repos["main"].contains_key(&name));
    }
}

#[test]
fn names_of_a_subscription_have_to_exist() {
    let request = request(
        r#"{
            "a": {"from": "t", "where": {"op": "exists", "field": ["x"]}},
            "b": {
                "subscribe": [
                    {
                        "table": "t",
                        "filter": {"op": "exists", "field": ["y"]},
                        "events": "all"
                    }
                ]
            }
        }"#,
    );
    assert_eq!(asked(&request), ["main: x Read, y Write"]);

    let error = request.encode(&empty(&["main"])).unwrap_err();
    assert_eq!(error.kind, NamedErrorKind::Name);
    assert_eq!(error.path, "$.batch.queries.b.subscribe[0].filter.field[0]");
    assert!(error.message.contains("subscription"), "{error}");
}

/// The rows of a full history carry `_version` and `_ts` only when these names
/// are registered, so they are asked for although the request has none.
#[test]
fn a_full_history_asks_for_its_metadata() {
    let request = request(
        r#"{
            "a": {"from": "t", "temporal": {"kind": "history"}}
        }"#,
    );
    assert_eq!(asked(&request), ["main: _ts Read, _version Read"]);
}

#[test]
fn an_unknown_name_of_a_read_matches_nothing() {
    let request = request(
        r#"{
            "a": {"from": "t", "where": {"op": "eq", "field": ["nowhere"], "value": 1}}
        }"#,
    );
    let batch = batch_of(&request.encode(&empty(&["main"])).unwrap());
    let shamir_query_types::batch::BatchOp::Read(query) = &batch.queries[0].op else {
        panic!("not a read");
    };
    let Some(Filter::Eq {
        field: FieldTarget::Source(path),
        ..
    }) = &query.r#where
    else {
        panic!("not the filter: {:?}", query.r#where);
    };
    assert_eq!(path.segments()[0].get(), u64::MAX);
    assert!(path.segments()[0].is_reserved_absent());
}

/// One id for both would be one grouping key twice, which the decoder refuses.
/// They count down in the order of the names, as in the TypeScript client.
#[test]
fn unknown_names_of_a_read_have_different_ids() {
    let request = request(
        r#"{
            "a": {"from": "t", "group_by": {"fields": [["nowhere"], ["neither"], ["known"]]}}
        }"#,
    );
    let mut names = Names::new();
    names.insert("main", RepoNames::new([3; 16], [("known".to_owned(), 7)]));
    let batch = batch_of(&request.encode(&names).unwrap());
    let shamir_query_types::batch::BatchOp::Read(query) = &batch.queries[0].op else {
        panic!("not a read");
    };
    let group = query.group_by.as_ref().unwrap();
    let ids = group.fields.iter().map(|path| path.segments()[0].get());
    assert_eq!(ids.collect::<Vec<_>>(), [u64::MAX - 1, u64::MAX, 7]);
}

#[test]
fn an_unknown_name_of_a_write_is_refused() {
    let request = request(
        r#"{
            "a": {"insert_into": "t", "values": [{"known": 1}, {"new": {"deep": 1}}]}
        }"#,
    );
    let mut names = Names::new();
    let ids = [("known".to_owned(), 1), ("new".to_owned(), 2)];
    names.insert("main", RepoNames::new([3; 16], ids));
    let error = request.encode(&names).unwrap_err();
    assert_eq!(error.kind, NamedErrorKind::Name);
    assert_eq!(error.path, "$.batch.queries.a.values[1].new.deep");
    assert!(error.message.contains("\"deep\""), "{error}");
}

#[test]
fn a_repository_without_a_dictionary_has_no_names() {
    let request = request(
        r#"{
            "a": {"from": ["second", "t"], "where": {"op": "exists", "field": ["x"]}}
        }"#,
    );
    let error = request.encode(&empty(&["main"])).unwrap_err();
    assert_eq!(error.kind, NamedErrorKind::Name);
    assert!(error.message.contains(SECOND), "{error}");
}

/// The table is that of the whole request, in the order the repositories are
/// first met; a nested body inherits it.
#[test]
fn the_scope_table_stands_at_the_root_only() {
    let request = request(
        r#"{
            "a": {
                "batch": {
                    "id": 1,
                    "queries": {
                        "b": {"from": ["second", "users"]}
                    }
                }
            },
            "c": {"from": "users"}
        }"#,
    );
    let batch = batch_of(&request.encode(&names_for(request.wanted())).unwrap());
    let repos: Vec<&str> = batch
        .scopes
        .iter()
        .map(|scope| scope.repo.as_str())
        .collect();
    assert_eq!(repos, [SECOND, "main"]);
}

/// A repository this very batch creates has no dictionary yet; the server
/// judges it.
#[test]
fn a_repository_that_does_not_exist_is_not_declared() {
    let request = request(
        r#"{
            "a": {"create_repo": "new"},
            "b": {"create_table": "t", "repo": "new"}
        }"#,
    );
    assert_eq!(asked(&request), ["new: "]);
    let batch = batch_of(&request.encode(&Names::new()).unwrap());
    assert!(batch.scopes.is_empty());
}

/// A cursor and a point read cannot leave the declaration to the server.
#[test]
fn a_cursor_needs_the_dictionary_of_its_repository() {
    let cursor = parse(
        br#"{
            "op": "create_cursor",
            "query_version": 5,
            "db": "app",
            "query": {"from": ["second", "t"]},
            "page_size": 5
        }"#,
    )
    .unwrap();
    assert_eq!(asked(&cursor), ["second: "]);
    let error = cursor.encode(&empty(&["main"])).unwrap_err();
    assert_eq!(
        (error.kind, error.path.as_str()),
        (NamedErrorKind::Name, "$.scopes")
    );
}

#[test]
fn an_id_of_zero_is_refused() {
    let request = request(
        r#"{
            "a": {"from": "t", "where": {"op": "exists", "field": ["x"]}}
        }"#,
    );
    let mut names = Names::new();
    names.insert("main", RepoNames::new([3; 16], [("x".to_owned(), 0)]));
    assert_eq!(
        request.encode(&names).unwrap_err().kind,
        NamedErrorKind::Name
    );
}

/// `Debug` ends up in logs, and a request may hold a password.
#[test]
fn debug_shows_no_values() {
    let request = parse(
        br#"{
            "op": "create_scram_user",
            "name": "alice",
            "password": "s3cret",
            "hmac": "cafe"
        }"#,
    )
    .unwrap();
    assert_eq!(
        format!("{request:?}"),
        r#"NamedRequest { op: "create_scram_user", db: None, .. }"#
    );
}

/// A root without field names asks for nothing.
#[test]
fn other_roots_ask_for_nothing() {
    let ping = parse(br#"{"op": "ping"}"#).unwrap();
    assert!(ping.wanted().repos.is_empty());
    assert_eq!((ping.op(), ping.db()), ("ping", None));
}

/// The draft has the operations of the request that is sent, before any name
/// has an id.
#[test]
fn a_draft_shows_the_operations_before_the_names_are_known() {
    let json = request_of(
        r#"{
            "gone": {"drop_table": "old", "repo": "main", "hmac": "confirm"},
            "new": {"insert_into": "t", "values": [{"never_seen": 1}]}
        }"#,
    );
    let (request, draft) = parse_with_draft(json.as_bytes()).unwrap();
    let DbRequest::Execute { batch: draft, .. } = draft else {
        panic!("not a batch: {draft:?}");
    };
    assert!(request.encode(&empty(&["main"])).is_err());

    let mut names = Names::new();
    let ids = [("never_seen".to_owned(), 77)];
    names.insert("main", RepoNames::new([3; 16], ids));
    let sent = batch_of(&request.encode(&names).unwrap());
    let operations = |batch: &BatchRequest| -> Vec<&'static str> {
        let entries = batch.queries.values();
        entries.map(|entry| entry.op.activity_name()).collect()
    };
    assert_eq!(operations(&draft), operations(&sent));
    let dropped = |batch: BatchRequest| batch.queries.into_values().next().unwrap().op;
    assert_eq!(dropped(draft), dropped(sent));
}
