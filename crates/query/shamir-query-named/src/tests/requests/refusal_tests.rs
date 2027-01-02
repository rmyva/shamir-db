//! What is refused, where, and with which words.

use shamir_query_types::batch::BatchLimits;
use shamir_query_types::filter::{
    check_filter_depth, check_select_expr_depth, Filter, FilterValue, MAX_FILTER_DEPTH,
};
use shamir_query_types::read::{FieldId, FieldTarget, IdPath, SelectExpr, SelectExprValue};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::preflight::raw_cursor::MAX_REQUEST_VALUES;
use shamir_query_types::write::DVal;

use crate::json::MAX_BYTES;
use crate::tests::cases::request_of;
use crate::{parse, NamedError, NamedErrorKind};

fn refused(json: &str) -> NamedError {
    match parse(json.as_bytes()) {
        Err(error) => error,
        Ok(_) => panic!("accepted: {json}"),
    }
}

/// `json` is refused at `path` with a message that contains `words`.
fn check(json: &str, path: &str, words: &str) {
    let error = refused(json);
    assert_eq!(error.path, path, "{error}\n{json}");
    assert!(error.message.contains(words), "{error}\n{json}");
    assert_eq!(error.kind, NamedErrorKind::Shape, "{error}\n{json}");
}

/// `json` is beyond a limit at `path`.
fn check_limit(json: &str, path: &str) {
    let error = refused(json);
    assert_eq!(error.kind, NamedErrorKind::Limit, "{error}");
    assert_eq!(error.path, path, "{error}");
}

/// The entry `a` of a batch is refused; `path` continues that of the entry.
fn check_entry(entry: &str, path: &str, words: &str) {
    let json = request_of(&format!("{{\"a\": {entry}}}"));
    check(&json, &format!("$.batch.queries.a{path}"), words);
}

/// A value that is stored is refused.
fn check_value(value: &str, words: &str) {
    let entry = format!(r#"{{"insert_into": "t", "values": [{{"x": {value}}}]}}"#);
    check_entry(&entry, ".values[0].x", words);
}

/// A value that is compared is refused.
fn check_literal(value: &str, path: &str, words: &str) {
    let entry =
        format!(r#"{{"from": "t", "where": {{"op": "eq", "field": ["x"], "value": {value}}}}}"#);
    check_entry(&entry, &format!(".where.value{path}"), words);
}

#[test]
fn text_that_is_not_json() {
    for text in [
        "",
        "{",
        "[1,]",
        r#"{"op": "ping",}"#,
        r#"{"op": "ping"} x"#,
        r#"{"op" "ping"}"#,
        r#"{op: "ping"}"#,
        r#"{"op": 'ping'}"#,
        r#"{"op": "pi"#,
        r#"{"op": "\ud800"}"#,
        r#"{"op": 01}"#,
        r#"{"op": 1.}"#,
        r#"{"op": +1}"#,
        r#"{"op": nul}"#,
        r#"{"op": NaN}"#,
        "\u{feff}{}",
    ] {
        assert_eq!(refused(text).kind, NamedErrorKind::Json, "{text}");
    }
    assert_eq!(
        parse(b"{\"op\": \"\xff\"}").unwrap_err().kind,
        NamedErrorKind::Json
    );
}

#[test]
fn a_member_given_twice() {
    check(r#"{"op": "ping", "op": "status"}"#, "$.op", "given twice");
    // More members than are compared one by one.
    let many: Vec<String> = (0..20).map(|n| format!("\"f{n}\": 1")).collect();
    let row = format!("{{{}, \"f3\": 2}}", many.join(", "));
    let entry = format!(r#"{{"insert_into": "t", "values": [{row}]}}"#);
    check_entry(&entry, ".values[0].f3", "given twice");
}

#[test]
fn a_request_beyond_the_limits() {
    let large = vec![b' '; MAX_BYTES + 1];
    assert_eq!(parse(&large).unwrap_err().kind, NamedErrorKind::Limit);

    // Far deeper than any stack: refused before a value is built.
    for (open, close) in [("[", "]"), ("{\"x\":", "}")] {
        let deep = format!("{}1{}", open.repeat(100_000), close.repeat(100_000));
        assert_eq!(refused(&deep).kind, NamedErrorKind::Limit);
        assert_eq!(refused(&open.repeat(100_000)).kind, NamedErrorKind::Limit);
    }

    let many = format!("[{}1]", "1,".repeat(1 << 21));
    assert_eq!(refused(&many).kind, NamedErrorKind::Limit);

    let aliases: Vec<String> = (0..1001)
        .map(|n| format!("\"q{n}\": {{\"from\": \"t\"}}"))
        .collect();
    let error = refused(&request_of(&format!("{{{}}}", aliases.join(", "))));
    assert_eq!(error.kind, NamedErrorKind::Limit);
    assert_eq!(error.path, "$.batch.queries");
}

/// `innermost` inside `levels` times `open` and `close`.
fn nested(levels: usize, open: &str, innermost: &str, close: &str) -> String {
    format!("{}{innermost}{}", open.repeat(levels), close.repeat(levels))
}

/// `entry` is accepted where the server's own rule holds, else refused for its
/// depth at a place that starts with `path`.
fn check_depth(entry: &str, path: &str, accepted: bool) {
    let error = parse(request_of(&format!("{{\"a\": {entry}}}")).as_bytes()).err();
    match error {
        None => assert!(accepted, "accepted beyond the depth: {entry}"),
        Some(error) => {
            assert!(!accepted, "{error}");
            assert_eq!(error.kind, NamedErrorKind::Limit, "{error}");
            let start = format!("$.batch.queries.a{path}");
            assert!(error.path.starts_with(&start), "{error}");
        }
    }
}

/// Written data nests as deep as the server decodes it. An inserted row is the
/// case that counts: its decoder takes any depth, the table does not.
#[test]
fn data_as_deep_as_the_server_stores() {
    for levels in [MAX_FILTER_DEPTH - 1, MAX_FILTER_DEPTH] {
        let value = (0..levels).fold(DVal::Int(1), |value, _| DVal::Array(vec![value]));
        let row = DVal::Map([(FieldId::new(1).unwrap(), value)].into_iter().collect());
        let accepted = wire_decode::<DVal>(&wire_encode(&row).unwrap()).is_ok();
        assert_eq!(accepted, levels < MAX_FILTER_DEPTH);

        let value = nested(levels, "[", "1", "]");
        check_depth(
            &format!(r#"{{"insert_into": "t", "values": [{{"x": {value}}}]}}"#),
            ".values[0].x[0]",
            accepted,
        );
        check_depth(
            &format!(r#"{{"update": "t", "set": {{"x": {value}}}}}"#),
            ".set.x[0]",
            accepted,
        );
        // A key is a value itself, not a member of a map: one level more.
        check_depth(
            &format!(r#"{{"from": "t", "pagination": {{"mode": "After", "key": [[{value}]]}}}}"#),
            ".pagination.key[0][0]",
            accepted,
        );
    }
}

#[test]
fn filters_as_deep_as_the_server_evaluates() {
    let field = || FieldTarget::Source(IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap());
    for levels in [MAX_FILTER_DEPTH - 2, MAX_FILTER_DEPTH - 1, MAX_FILTER_DEPTH] {
        let exists = Filter::Exists { field: field() };
        let filter = (0..levels).fold(exists, |filter, _| Filter::Not {
            filter: Box::new(filter),
        });
        let exists = r#"{"op": "exists", "field": ["x"]}"#;
        let named = nested(levels, r#"{"op": "not", "filter": "#, exists, "}");
        let accepted = check_filter_depth(&filter).is_ok();
        assert_eq!(accepted, levels < MAX_FILTER_DEPTH);
        check_depth(
            &format!(r#"{{"from": "t", "where": {named}}}"#),
            ".where.filter",
            accepted,
        );
        check_depth(
            &format!(r#"{{"from": "t", "when": {named}}}"#),
            ".when.filter",
            accepted,
        );

        // A value counts on from its filter.
        let value = (0..levels).fold(FilterValue::Null, |value, _| {
            FilterValue::Array(vec![value])
        });
        let filter = Filter::Eq {
            field: field(),
            value,
        };
        let named = nested(levels, "[", "null", "]");
        check_depth(
            &format!(
                r#"{{"from": "t", "where": {{"op": "eq", "field": ["x"], "value": {named}}}}}"#
            ),
            ".where.value[0]",
            check_filter_depth(&filter).is_ok(),
        );
    }
}

#[test]
fn select_expressions_as_deep_as_the_server_evaluates() {
    let literal = || SelectExpr::Literal {
        value: SelectExprValue::Int(1),
    };
    for levels in [MAX_FILTER_DEPTH - 1, MAX_FILTER_DEPTH] {
        let expression = (0..levels).fold(literal(), |left, _| SelectExpr::Add {
            left: Box::new(left),
            right: Box::new(literal()),
        });
        let accepted = check_select_expr_depth(&expression).is_ok();
        assert_eq!(accepted, levels < MAX_FILTER_DEPTH);
        let one = r#"{"op": "literal", "value": 1}"#;
        let named = nested(
            levels,
            &format!(r#"{{"op": "add", "right": {one}, "left": "#),
            one,
            "}",
        );
        check_depth(
            &format!(
                r#"{{"from": "t", "select": {{"items": [{{"type": "expr", "expr": {named}}}]}}}}"#
            ),
            ".select.items[0].expr.left",
            accepted,
        );
    }
}

/// Ten operations inside each other, as the decoder counts them.
#[test]
fn bodies_as_deep_as_the_decoder_takes() {
    let read = r#"{"from": "t"}"#;
    let nest = |bodies: usize| {
        nested(
            bodies,
            r#"{"batch": {"id": 1, "queries": {"b": "#,
            read,
            "}}}",
        )
    };
    check_depth(&nest(9), "", true);
    check_depth(&nest(10), ".batch.queries.b", false);
}

/// Bindings and results of one body are capped like its operations.
#[test]
fn a_body_with_too_many_bindings_or_results() {
    let most = BatchLimits::CEILING.max_queries;
    let bind = |count: usize| {
        let bind: Vec<String> = (0..count).map(|n| format!("\"p{n}\": 1")).collect();
        request_of(&format!(
            r#"{{"a": {{"batch": {{"id": 1, "queries": {{}}}}, "bind": {{{}}}}}}}"#,
            bind.join(", ")
        ))
    };
    assert!(parse(bind(most).as_bytes()).is_ok());
    check_limit(&bind(most + 1), "$.batch.queries.a.bind");

    let only = |count: usize| {
        let results = vec!["\"a\""; count].join(", ");
        request_of(r#"{"a": {"from": "t"}}"#).replacen(
            "\"queries\"",
            &format!("\"return_only\": [{results}], \"queries\""),
            1,
        )
    };
    assert!(parse(only(most).as_bytes()).is_ok());
    check_limit(&only(most + 1), "$.batch.return_only");
}

/// The steps of a path are values of the request, those of all paths together;
/// one path has no limit of its own.
#[test]
fn paths_with_too_many_steps() {
    let request = |paths: &[String]| {
        let values: Vec<String> = paths
            .iter()
            .map(|path| format!(r#"{{"$query": "b", "path": "{path}"}}"#))
            .collect();
        request_of(&format!(
            r#"{{
                "a": {{"from": "t", "where": {{"op": "in", "field": ["x"], "values": [{}]}}}},
                "b": {{"from": "t"}}
            }}"#,
            values.join(", ")
        ))
    };
    let place = |index: usize| format!("$.batch.queries.a.where.values[{index}].path");

    let long = ["[0]".repeat(10_000), ".x".repeat(10_000)];
    assert!(parse(request(&long).as_bytes()).is_ok());

    let every_row = "[]".repeat(MAX_REQUEST_VALUES + 1);
    check_limit(&request(&[every_row]), &place(0));
    // A name is three values: a map, its key and the id.
    let names = ".x".repeat(MAX_REQUEST_VALUES / 3 + 1);
    check_limit(&request(&[names]), &place(0));
    let half = "[]".repeat(MAX_REQUEST_VALUES / 2);
    check_limit(&request(&[half.clone(), half.clone(), half]), &place(2));
}

/// What only the decoder knows is refused as well, for the whole request.
#[test]
fn a_request_only_the_decoder_refuses() {
    // More names than one touch takes.
    let names = vec!["\"n\""; 257].join(", ");
    let touch = format!(
        r#"{{
            "interner_touch": "main",
            "names": [{names}],
            "incarnation": {{"$bin": "BwcHBwcHBwcHBwcHBwcHBw"}}
        }}"#
    );
    let error = refused(&request_of(&format!("{{\"a\": {touch}}}")));
    assert_eq!(
        (error.kind, error.path.as_str()),
        (NamedErrorKind::Shape, "$")
    );
    assert!(error.message.contains("the server refuses"), "{error}");

    // A literal of a filter is three values on the wire and one in the text.
    let values = vec!["1"; MAX_REQUEST_VALUES / 3 + 1].join(",");
    let read = format!(
        r#"{{"from": "t", "where": {{"op": "in", "field": ["x"], "values": [{values}]}}}}"#
    );
    check_limit(&request_of(&format!("{{\"a\": {read}}}")), "$");
}

#[test]
fn roots() {
    check("7", "$", "expected an object");
    check("{}", "$.op", "names itself");
    check(r#"{"op": 1}"#, "$.op", "found a number");
    check(r#"{"op": "pong"}"#, "$.op", "no request \"pong\"");
    check(r#"{"op": "ping", "x": 1}"#, "$.x", "no member is expected");
    check(
        r#"{"op": "tx_rollback", "db": "app", "tx_handle": 41, "surprise": true}"#,
        "$.surprise",
        "no member \"surprise\"",
    );
    check(
        r#"{"op": "tx_rollback", "db": "app"}"#,
        "$.tx_handle",
        "missing",
    );
    check(
        r#"{"op": "tx_rollback", "db": 7, "tx_handle": 41}"#,
        "$.db",
        "expected a string, found a number",
    );
    // The reserved spelling of the dictionary is not that of the builders.
    check(
        r#"{"op": "repl", "repl_op": "hello", "proto_ver": 1, "node_id": "n"}"#,
        "$.variant",
        "missing",
    );
    check(
        r#"{"op": "create_cursor", "query_version": 5, "db": "app", "query": {"from": "t"}, "page_size": 1, "scopes": []}"#,
        "$.scopes",
        "does not carry",
    );
    // Leaving the session out must not end all of them.
    check(
        r#"{"op": "kick_sessions", "user": "bob"}"#,
        "$.session",
        "missing",
    );
}

/// A version the server refuses is named before anything else of the request.
#[test]
fn versions_of_the_query_language() {
    for op in [
        "execute",
        "tx_begin",
        "tx_execute",
        "tx_commit",
        "wait_for_visibility",
        "create_cursor",
    ] {
        let place = "$.query_version";
        check(&format!(r#"{{"op": "{op}"}}"#), place, "missing");
        check(
            &format!(r#"{{"op": "{op}", "query_version": 4}}"#),
            place,
            "expected version 5, found 4",
        );
        check(
            &format!(r#"{{"op": "{op}", "query_version": "5"}}"#),
            place,
            "expected an integer",
        );
    }
}

#[test]
fn numbers_by_their_declared_type() {
    let begin =
        |handle: &str| format!(r#"{{"op": "tx_rollback", "db": "app", "tx_handle": {handle}}}"#);
    check(&begin("-1"), "$.tx_handle", "from 0 to");
    check(&begin("1.5"), "$.tx_handle", "expected an integer");
    check(&begin("5.0"), "$.tx_handle", "expected an integer");
    check(&begin("\"5\""), "$.tx_handle", "found a string");
    check(&begin("9007199254740992"), "$.tx_handle", "$u64");
    check(&begin(r#"{"$u64": 5}"#), "$.tx_handle", "takes a text");
    check(
        &begin(r#"{"$u64": "18446744073709551616"}"#),
        "$.tx_handle",
        "out of range",
    );
    check(&begin(r#"{"$i64": "-1"}"#), "$.tx_handle", "from 0 to");
    check(
        &begin(r#"{"$i64": "05"}"#),
        "$.tx_handle",
        "decimal integer",
    );
    check(
        &begin(r#"{"$f64": "5"}"#),
        "$.tx_handle",
        "expected an integer",
    );
    check(
        r#"{"op": "issue_rest_nonces", "count": 4294967296}"#,
        "$.count",
        "from 0 to 4294967295",
    );
    check(
        r#"{"op": "change_password_challenge", "client_nonce_cp": "AQID"}"#,
        "$.client_nonce_cp",
        "$bin",
    );
    for bin in ["AQ==", "AQ=", "A", "AR", "A+", "A/"] {
        check(
            &format!(
                r#"{{"op": "change_password_challenge", "client_nonce_cp": {{"$bin": "{bin}"}}}}"#
            ),
            "$.client_nonce_cp",
            "base64url",
        );
    }
}

#[test]
fn batches() {
    let batch = |members: &str| {
        format!(r#"{{"op": "execute", "query_version": 5, "db": "app", "batch": {members}}}"#)
    };
    check(&batch("[]"), "$.batch", "expected an object");
    check(&batch(r#"{"queries": {}}"#), "$.batch.id", "missing");
    check(&batch(r#"{"id": 1}"#), "$.batch.queries", "missing");
    check(
        &batch(r#"{"id": -1, "queries": {}}"#),
        "$.batch.id",
        "from 0 to",
    );
    check(
        &batch(r#"{"id": 1, "queries": {}, "scopes": []}"#),
        "$.batch.scopes",
        "does not carry",
    );
    check(
        &batch(r#"{"id": 1, "queries": {}, "isolation": "none"}"#),
        "$.batch.isolation",
        "\"none\" is not one of snapshot",
    );
    check(
        &batch(r#"{"id": 1, "queries": {}, "return_only": ["b"]}"#),
        "$.batch.return_only[0]",
        "no operation \"b\"",
    );
    check(
        &batch(r#"{"id": 1, "queries": {"0": {"from": "t"}}}"#),
        "$.batch.queries.0",
        "is a number",
    );
    check(
        &batch(r#"{"id": 1, "queries": {"b": {"from": "t"}, "@b": {"from": "t"}}}"#),
        "$.batch.queries.@b",
        "given twice",
    );
    check(
        &batch(r#"{"id": 1, "queries": {"two words": 1}}"#),
        "$.batch.queries[\"two words\"]",
        "expected an object",
    );
}

#[test]
fn entries() {
    check_entry("{}", "", "names no operation");
    check_entry(
        r#"{"unknown_operator": true}"#,
        "",
        "\"unknown_operator\" is not one",
    );
    check_entry(
        r#"{"from": "t", "insert_into": "t", "values": []}"#,
        "",
        "two operations",
    );
    // The lowered form of the clients is not the named one.
    check_entry(
        r#"{"variant": "from", "from": {"repo": "main", "table": "t"}}"#,
        ".variant",
        "no member",
    );
    check_entry(r#"{"from": 7}"#, ".from", "found a number");
    check_entry(r#"{"from": ["t"]}"#, ".from", "[repo, table]");
    check_entry(
        r#"{"from": "t", "limit": 5}"#,
        ".limit",
        "no member \"limit\"",
    );
    check_entry(
        r#"{"from": "t", "after": ["b"]}"#,
        ".after[0]",
        "no operation",
    );
    check_entry(
        r#"{"from": "t", "after": [0]}"#,
        ".after[0]",
        "found a number",
    );
    check_entry(r#"{"insert_into": "t"}"#, ".values", "missing");
    check_entry(
        r#"{"insert_into": "t", "records_idmsgpack": []}"#,
        ".records_idmsgpack",
        "no member",
    );
    check_entry(
        r#"{"list": "planets"}"#,
        ".list",
        "\"planets\" is not one of",
    );
    check_entry(r#"{"list": "users", "repo": "main"}"#, ".repo", "no member");
    check_entry(
        r#"{"list_activity": 1, "scope": "own", "kind": "all"}"#,
        ".list_activity",
        "expected true",
    );
    check_entry(r#"{"cancel_tx": 1, "repo": "main"}"#, ".repo", "no member");
    check_entry(
        r#"{"chmod": {"table": ["app", "main"]}, "mode": 1}"#,
        ".chmod.table",
        "expected 3 elements, found 2",
    );
    check_entry(
        r#"{"chmod": {"database": "app", "function": "f"}, "mode": 1}"#,
        ".chmod",
        "exactly one of",
    );
    // Leaving the group out must not clear it.
    check_entry(r#"{"chgrp": {"database": "app"}}"#, ".group", "missing");
    check_entry(
        r#"{"alter_subscription": "s", "action": "set_profile"}"#,
        ".action",
        "is written",
    );
    check_entry(
        r#"{"alter_repo": "main", "durability": {"wal_retention_max_bytes": 0}}"#,
        ".durability.wal_retention_max_bytes",
        "positive",
    );
}

#[test]
fn field_names() {
    let read =
        |field: &str| format!(r#"{{"from": "t", "where": {{"op": "exists", "field": {field}}}}}"#);
    check_entry(&read("[]"), ".where.field", "at least one");
    check_entry(&read("7"), ".where.field", "found a number");
    check_entry(&read("[1]"), ".where.field[0]", "found a number");
    check_entry(&read(r#"["a", 1]"#), ".where.field[1]", "found a number");
    check_entry(&read(r#"{"output": 0}"#), ".where.field", "by its label");
    check_entry(&read(r#"{"identity": false}"#), ".where.field", "identity");
    check_entry(
        r#"{"create_index": "i", "table": "t", "fields": ["a"]}"#,
        ".fields[0]",
        "an array of field names",
    );
    check_entry(
        r#"{"insert_into": "t", "values": [], "select": {"fields": [["a", "b"]]}}"#,
        ".select.fields[0]",
        "one field name",
    );
}

#[test]
fn values_that_have_no_form() {
    check_value("5.0", "ambiguous");
    check_value("1e3", "ambiguous");
    check_value("-0", "ambiguous");
    check_value("9007199254740992", "$i64");
    // Has no absolute value in 64 bits.
    check_value("-9223372036854775808", "$i64");
    check_value("1e999", "beyond the range");
    check_value(r#"{"$i64": 5}"#, "$i64 takes a text, not a number");
    check_value(r#"{"$i64": "9223372036854775808"}"#, "out of range");
    check_value(r#"{"$big": "18446744073709551616"}"#, "beyond 64 bits");
    check_value(r#"{"$dec": "1e5"}"#, "decimal number");
    check_value(r#"{"$f64": "NaN"}"#, "finite");
    check_value(r#"{"$f64": "inf"}"#, "64-bit float");
    check_value(r#"{"$set": [1]}"#, "no sets");
    check_value(r#"{"$set": 1}"#, "$set takes an array");
    check_value(r#"{"$map": 1}"#, "$map takes an object");
    check_value(r#"{"$weight": 1}"#, "is no tag");
    check_value(r#"{"$ref": "name"}"#, "only as an argument of $fn");
    check_value(r#"{"$fn": "NOW", "$expr": {}}"#, "one expression");
}

/// A map with an executable key is never stored as data without `$map`.
#[test]
fn maps_that_look_like_expressions() {
    // An operand: it runs, so the operation it names has to exist.
    check_entry(
        r#"{"update": "t", "set": {"x": {"$query": "adults", "path": "[0].name"}}}"#,
        ".set.x.$query",
        "no operation \"adults\"",
    );
    check_entry(
        r#"{"update": "t", "set": {"x": {"$fn": "x", "note": 1}}}"#,
        ".set.x.note",
        "takes no such member",
    );
    for key in ["$fn", "$query", "$expr", "$cond", "$param", "$event"] {
        check_entry(
            &format!(
                r#"{{
                    "add_schema_rule": "t",
                    "rule": {{"path": ["x"], "type": "any", "one_of": [{{"note": 1, "{key}": "a"}}]}}
                }}"#
            ),
            ".rule.one_of[0]",
            "only a value may stand here",
        );
    }
}

/// Where only a value may stand an expression is refused.
#[test]
fn expressions_in_the_place_of_data() {
    let rule = |value: &str| {
        format!(
            r#"{{
                "add_schema_rule": "t",
                "rule": {{"path": ["x"], "type": "any", "one_of": [{value}]}}
            }}"#
        )
    };
    check_entry(
        &rule(r#"{"$fn": "NOW"}"#),
        ".rule.one_of[0]",
        "only a value may stand here",
    );
    check_entry(
        r#"{
            "from": "t",
            "pagination": {"mode": "After", "key": [{"$param": "p"}]}
        }"#,
        ".pagination.key[0]",
        "only a value may stand here",
    );
}

#[test]
fn literals_and_expressions() {
    check_literal("{}", "", "no value here");
    check_literal(r#"{"a": 1}"#, "", "no value here");
    check_literal(r#"{"$map": {"a": 1}}"#, "", "no value here");
    check_literal(r#"{"$set": []}"#, "", "no value here");
    check_literal(r#"{"$fn": "NOW", "x": 1}"#, ".x", "takes no such member");
    check_literal(r#"{"$fn": {"args": []}}"#, ".$fn.name", "missing");
    check_literal(
        r#"{"$expr": {"op": "pow", "args": []}}"#,
        ".$expr.op",
        "\"pow\"",
    );
    check_literal(
        r#"{"$cond": {"if": {"op": "exists", "field": ["x"]}, "then": 1}}"#,
        ".$cond.else",
        "missing",
    );
    check_literal(r#"{"$event": "time"}"#, ".$event", "commit_version");
    check_literal(r#"{"$param": "p"}"#, ".$param", "no binding \"p\"");
    check_literal(r#"{"$query": "b"}"#, ".$query", "no operation \"b\"");
    check_literal(r#"{"$query": "a", "path": "[0"}"#, ".path", "malformed");
    check_literal(r#"{"$query": "a", "path": "a..b"}"#, ".path", "malformed");
    check_literal(
        r#"{"$query": "a", "path": "[99999999999999999999]"}"#,
        ".path",
        "malformed",
    );
    check_entry(
        r#"{"from": "t", "where": {"op": "near", "field": ["x"]}}"#,
        ".where.op",
        "\"near\" is not one of",
    );
    // An integer with no literal is refused where it could be stored.
    check_entry(
        r#"{"call": "f", "params": [{"$u64": "18446744073709551615"}]}"#,
        ".params[0]",
        "beyond i64",
    );
}

/// Ids are judged here and not only by the decoder, which names no place.
#[test]
fn record_ids_that_are_none() {
    for id in ["", "8DfbjXLth7APvt3qQPgt0", "8Dfb", &"1".repeat(100_000)] {
        check_entry(
            &format!(
                r#"{{"from": "t", "pagination": {{"mode": "After", "key": [1], "after_id": "{id}"}}}}"#
            ),
            ".pagination.after_id",
            "is not a record id",
        );
        check_entry(
            &format!(r#"{{"drop_index": "i", "table": "t", "request_id": "{id}"}}"#),
            ".request_id",
            "is not a record id",
        );
    }
}

#[test]
fn operands_with_a_field_in_the_wrong_place() {
    check_entry(
        r#"{
            "update": "t",
            "set": {"x": {"$expr": {"op": "add", "args": [{"$ref": "y"}, 1]}}}
        }"#,
        ".set.x.$expr.args[0].$ref",
        "only as an argument of $fn",
    );
    check_entry(
        r#"{
            "update": "t",
            "set": {"x": {"$fn": {"name": "f", "args": [[{"$ref": "y"}]]}}}
        }"#,
        ".set.x.$fn.args[0][0].$ref",
        "only as an argument of $fn",
    );
}

#[test]
fn nested_bodies() {
    let nested = |bind: &str, value: &str| {
        format!(
            r#"{{
                "batch": {{
                    "id": 1,
                    "queries": {{
                        "b": {{"from": "t", "where": {{"op": "eq", "field": ["x"], "value": {value}}}}}
                    }}
                }},
                "bind": {bind}
            }}"#
        )
    };
    let inner = ".batch.queries.b.where.value";
    check_entry(
        &nested("{}", r#"{"$param": "p"}"#),
        &format!("{inner}.$param"),
        "no binding",
    );
    // A nested body does not see the aliases around it.
    check_entry(
        &nested("{}", r#"{"$query": "a"}"#),
        &format!("{inner}.$query"),
        "no operation",
    );
    // Nor the bindings of the body around it.
    let inner_batch = r#"{
        "batch": {
            "id": 1,
            "queries": {
                "b": {
                    "batch": {
                        "id": 1,
                        "queries": {
                            "c": {"call": "f", "params": [{"$param": "p"}]}
                        }
                    }
                }
            }
        },
        "bind": {"p": 1}
    }"#;
    check_entry(
        inner_batch,
        ".batch.queries.b.batch.queries.c.params[0].$param",
        "no binding \"p\"",
    );
    check_entry(&nested(r#"{"0": 1}"#, "1"), ".bind.0", "is a number");
    check_entry(
        &nested(r#"{"p": 1, "@p": 2}"#, "1"),
        ".bind.@p",
        "given twice",
    );
    check_entry(
        r#"{"over": [1], "bind_row": "r", "batch": {"id": 1, "queries": {}}}"#,
        ".over",
        "no member \"over\"",
    );
    check_entry(
        r#"{"over": [1], "for_each": {"id": 1, "queries": {}}}"#,
        ".bind_row",
        "missing",
    );
}

/// The server fills both columns with one of the values, so neither is lost in
/// silence.
#[test]
fn a_grouping_key_with_the_label_of_another_column() {
    let words = "another column has the label";
    check_entry(
        r#"{
            "from": "t",
            "select": {"items": [{"type": "count_all", "alias": "city"}]},
            "group_by": {"fields": [["age"], ["address", "city"]]}
        }"#,
        ".group_by.fields[1]",
        words,
    );
    check_entry(
        r#"{
            "from": "t",
            "select": {"items": [{"type": "count_all"}]},
            "group_by": {"fields": [["home", "city"], ["work", "city"]]}
        }"#,
        ".group_by.fields[1]",
        words,
    );
    // The key takes the label of the column that selects it.
    let request = request_of(
        r#"{
            "a": {
                "from": "t",
                "select": {
                    "items": [
                        {"type": "count_all", "alias": "city"},
                        {"type": "field", "path": ["address", "city"], "alias": "home"}
                    ]
                },
                "group_by": {"fields": [["address", "city"]]}
            }
        }"#,
    );
    assert!(parse(request.as_bytes()).is_ok());
}

#[test]
fn output_columns() {
    let select = |items: &str| format!(r#"{{"from": "t", "select": {{"items": {items}}}}}"#);
    check_entry(
        &select(r#"[{"type": "field", "path": ["a"]}, {"type": "field", "path": ["b", "a"]}]"#),
        ".select.items[1]",
        "the label \"a\"",
    );
    check_entry(
        &select(r#"[{"type": "count_all", "alias": 0}]"#),
        ".select.items[0].alias",
        "found a number",
    );
    for (items, place) in [
        (
            r#"[{"type": "all"}, {"type": "count_all"}]"#,
            ".select.items[0]",
        ),
        (
            r#"[{"type": "field", "path": ["a"]}, {"type": "all"}]"#,
            ".select.items[1]",
        ),
        (r#"[{"type": "all"}, {"type": "all"}]"#, ".select.items[0]"),
    ] {
        check_entry(&select(items), place, "stands alone");
    }
    check_entry(&select("[7]"), ".select.items[0]", "expected an object");
    check_entry(&select("7"), ".select.items", "expected an array");
    check_entry(
        r#"{"from": "t", "group_by": {"fields": [["a"]], "output_slots": [1]}}"#,
        ".group_by.output_slots",
        "does not carry",
    );
}

/// A refusal shows the caller's text only in part.
#[test]
fn a_refusal_is_short() {
    let name = "n".repeat(100_000);
    let error = refused(&format!(r#"{{"op": "ping", "{name}": 1}}"#));
    assert!(error.to_string().len() < 200, "{}", error.to_string().len());
}
