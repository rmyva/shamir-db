//! What a refusal says of operations that are not confirmed: which, where, and
//! that it always fits.

use shamir_query_named::server::parse_with_draft;

use super::super::support::{apply_a_drop, drops_applied, plan_three_drops};
use crate::engine::server::jack::reply::MAX_REFUSAL_BYTES;
use crate::engine::server::jack::request::{confirm, Unconfirmed};

const KEY: [u8; 32] = [0x5a; 32];

/// The message of the refusal in at most `limit` bytes; `None` when the request
/// lacks nothing.
fn message(request: &str, superuser: bool, limit: usize) -> Option<String> {
    let parsed = parse_with_draft(request.as_bytes());
    let (named, mut draft) = parsed.unwrap_or_else(|error| panic!("{error}: {request}"));
    confirm(&mut draft, &KEY).unwrap_or_else(|refusal| panic!("{refusal:?}"));
    let unconfirmed = Unconfirmed::of(&named, &draft, superuser)?;
    let json = unconfirmed.refusal(limit).into_json(7);
    assert!(json.len() <= limit, "{} bytes", json.len());
    let reply: serde_json::Value = serde_json::from_slice(&json).expect("JSON");
    assert_eq!(reply["code"], "hmac_required", "{reply}");
    let message = reply["message"].as_str().expect("a message");
    Some(message.to_owned())
}

fn batch(queries: &str) -> String {
    format!(
        r#"{{
            "op": "execute",
            "query_version": 5,
            "db": "app",
            "batch": {{"id": 1, "queries": {queries}}}
        }}"#
    )
}

/// The answer is complete, so the second try passes.
#[test]
fn every_operation_without_the_word_is_named_with_its_place() {
    let request = |hmac: &str| {
        batch(&format!(
            r#"{{
                "all": {{"from": "users"}},
                "first": {{"drop_table": "users", "repo": "main"{hmac}}},
                "second": {{"drop_table": "users", "repo": "main", "hmac": "confirm"}},
                "my loop": {{
                    "over": [1],
                    "bind_row": "row",
                    "for_each": {{
                        "id": 1,
                        "queries": {{
                            "inner": {{
                                "batch": {{
                                    "id": 1,
                                    "queries": {{
                                        "group": {{"drop_group": {{"name": "staff"}}{hmac}}}
                                    }}
                                }}
                            }}
                        }}
                    }}
                }}
            }}"#
        ))
    };
    assert_eq!(
        message(&request(""), true, 4096).as_deref(),
        Some(concat!(
            r#"not confirmed: add "hmac": "confirm" to "#,
            r#"drop_table database "app", repository "main", table "users" at $.batch.queries.first, "#,
            r#"drop_group group "staff" at $.batch.queries["my loop"].for_each.queries.inner.batch.queries.group"#
        ))
    );
    assert_eq!(
        message(&request(r#", "hmac": "confirm""#), true, 4096),
        None
    );
}

/// Whoever is no superuser lacks the right, and the server says that.
#[test]
fn an_account_request_is_named_to_a_superuser_only() {
    let kick = r#"{"op": "kick_sessions", "user": "bob", "session": null}"#;
    let expected =
        r#"not confirmed: add "hmac": "confirm" to kick_sessions user "bob", all sessions at $"#;
    assert_eq!(message(kick, true, 4096).as_deref(), Some(expected));
    assert_eq!(message(kick, false, 4096), None);

    let kick_one = r#"{"op": "kick_sessions", "user": "bob", "session": 90210}"#;
    let expected_one = r#"not confirmed: add "hmac": "confirm" to kick_sessions user "bob", session handle 90210 at $"#;
    assert_eq!(message(kick_one, true, 4096).as_deref(), Some(expected_one));
}

/// Access changes include their new owner and rename destination; session kicks
/// distinguish a concrete handle from every session.
#[test]
fn refusal_names_access_destinations_and_session_scope() {
    for (operation, expected) in [
        (
            r#"{"chown": {"table": ["app", "main", "users"]}, "owner": 42}"#,
            r#"chown database "app", repository "main", table "users", owner id 42"#,
        ),
        (
            r#"{"rename_group": {"name": "staff"}, "to": "engineering"}"#,
            r#"rename_group group "staff", destination group "engineering""#,
        ),
    ] {
        let request = batch(&format!(r#"{{"change": {operation}}}"#));
        let reply = message(&request, true, 4096).expect("a refusal");
        assert!(reply.contains(expected), "{reply}");
        assert!(reply.contains("at $.batch.queries.change"), "{reply}");
    }

    let kick_all = message(
        r#"{"op": "kick_sessions", "user": "bob", "session": null}"#,
        true,
        4096,
    )
    .expect("a refusal");
    assert!(
        kick_all.contains(r#"kick_sessions user "bob", all sessions at $"#),
        "{kick_all}"
    );
}

/// Names with quotes and control characters remain quoted in the refusal; Unicode names cut cleanly.
#[test]
fn refusal_names_quote_and_cut_target_names() {
    for name in ["a\"b\n".to_owned(), "ж".repeat(80)] {
        let encoded = serde_json::to_string(&name).expect("encode target name");
        let request = batch(&format!(
            r#"{{"gone": {{"drop_table": {encoded}, "repo": "main"}}}}"#
        ));
        let reply = message(&request, true, MAX_REFUSAL_BYTES).expect("a refusal");
        assert!(
            reply.contains(r#"database "app", repository "main""#),
            "{reply}"
        );
        if name.starts_with('a') {
            assert!(reply.contains(r#"table "a\"b\n""#), "{reply}");
        } else {
            assert!(
                reply.contains(&format!(r#"table "{}...""#, "ж".repeat(64))),
                "{reply}"
            );
        }
        assert!(!reply.contains('\n'), "{reply}");
    }
}

/// Cascade is part of each database, repository and table target to confirm.
#[test]
fn refusal_names_cascade_for_each_drop_scope() {
    for (op, expected) in [
        (
            r#"{"drop_db": "archive", "cascade": true}"#,
            r#"database "archive" (cascade)"#,
        ),
        (
            r#"{"drop_repo": "cold", "cascade": true}"#,
            r#"database "app", repository "cold" (cascade)"#,
        ),
        (
            r#"{"drop_table": "events", "repo": "cold", "cascade": true}"#,
            r#"database "app", repository "cold", table "events" (cascade)"#,
        ),
    ] {
        let request = batch(&format!(r#"{{"gone": {op}}}"#));
        let reply = message(&request, true, 4096).expect("a refusal");
        assert!(reply.contains(expected), "{reply}");
    }
}

/// Each operation is named at its place and carries all its request target components.
#[test]
fn refusal_names_object_and_place_for_each_gated_operation() {
    let cases = [
        ("drop_db", "archive", r#"database "archive""#),
        ("drop_repo", "cold", r#"database "app", repository "cold""#),
        (
            "drop_table",
            "users",
            r#"database "app", repository "main", table "users""#,
        ),
        (
            "drop_index",
            "idx",
            r#"database "app", repository "main", table "users", index "idx""#,
        ),
        ("drop_user", "bob", r#"user "bob""#),
        ("drop_function", "f", r#"server-wide function "f""#),
        ("drop_validator", "v", r#"server-wide validator "v""#),
        ("create_function", "f", r#"server-wide function "f""#),
        ("create_validator", "v", r#"server-wide validator "v""#),
    ];
    for (operation, name, object) in cases {
        let json = match operation {
            "drop_repo" => format!(r#"{{"gone": {{"drop_repo": "{name}"}}}}"#),
            "drop_table" => {
                format!(r#"{{"gone": {{"drop_table": "{name}", "repo": "main"}}}}"#)
            }
            "drop_index" => format!(
                r#"{{"gone": {{"drop_index": "{name}", "table": "users", "repo": "main"}}}}"#
            ),
            "drop_user" => format!(r#"{{"gone": {{"drop_user": "{name}"}}}}"#),
            "drop_function" => format!(r#"{{"gone": {{"drop_function": "{name}"}}}}"#),
            "drop_validator" => format!(r#"{{"gone": {{"drop_validator": "{name}"}}}}"#),
            "create_function" => format!(
                r#"{{"gone": {{"create_function": "{name}", "source": "return 1", "lang": "shamir", "replace": true}}}}"#
            ),
            "create_validator" => format!(
                r#"{{"gone": {{"create_validator": "{name}", "source": "return true", "lang": "shamir", "replace": true}}}}"#
            ),
            _ => format!(r#"{{"gone": {{"drop_db": "{name}"}}}}"#),
        };
        let reply = message(&batch(&json), true, 4096).expect("a refusal");
        let expected = format!(
            r#"not confirmed: add "hmac": "confirm" to {operation} {object} at $.batch.queries.gone"#
        );
        assert_eq!(reply, expected, "{operation}");
    }
}

/// The affected state is part of the confirmation target for both server-wide account flags.
#[test]
fn refusal_distinguishes_each_account_flag_and_value() {
    for (operation, flag) in [
        ("set_superuser", "superuser"),
        ("set_replicator", "replicator"),
    ] {
        for on in [true, false] {
            let request = format!(r#"{{"op": "{operation}", "user": "bob", "on": {on}}}"#);
            let expected = format!(
                r#"not confirmed: add "hmac": "confirm" to {operation} user "bob", on {on} at $"#
            );
            assert_eq!(
                message(&request, true, 4096).as_deref(),
                Some(expected.as_str()),
                "{flag} {on}"
            );
        }
    }
}

/// Index refusals name both the containing table and the index; user drops name the user.
#[test]
fn refusal_names_index_and_user_targets() {
    for (op, expected) in [
        (
            r#"{"drop_index": "by_name", "table": "users", "repo": "cold"}"#,
            r#"index "by_name""#,
        ),
        (r#"{"drop_user": "bob"}"#, r#"user "bob""#),
    ] {
        let request = batch(&format!(r#"{{"gone": {op}}}"#));
        let reply = message(&request, true, 4096).expect("a refusal");
        assert!(reply.contains(expected), "{reply}");
        if op.contains("drop_index") {
            assert!(reply.contains(r#"table "users""#), "{reply}");
            assert!(reply.contains(r#"repository "cold""#), "{reply}");
        }
    }
}

/// A set of very long operation names still keeps the whole reply bounded and counted.
#[test]
fn long_refusal_objects_keep_count_and_reply_bound() {
    let target = serde_json::to_string(&"\"".repeat(10_000)).expect("encode target name");
    let drops = (0..40)
        .map(|index| format!(r#""op{index}": {{"drop_table": {target}, "repo": "main"}}"#))
        .collect::<Vec<_>>()
        .join(",");
    let request = batch(&format!("{{{drops}}}"));
    let text = message(&request, true, MAX_REFUSAL_BYTES).expect("a refusal");
    assert!(text.contains("and "), "{text}");
    assert!(text.contains("..."), "{text}");
}

/// The server looks at the migration it plans, not at those that have run nor
/// at later ones.
#[test]
fn only_the_next_migration_is_looked_at() {
    let planned = message(&plan_three_drops(), true, 4096).expect("a refusal");
    let place = r#"drop_table database "app", repository "main", table "users" at $.batch.queries.migrate.payload.migrations[1].operations[0]"#;
    assert!(planned.ends_with(&format!(": {place}")), "{planned}");

    // The word does not help in it.
    let applied = message(&apply_a_drop(r#", "hmac": "confirm""#), true, 4096);
    assert!(applied
        .expect("a refusal")
        .contains("a migration cannot hold"));
}

/// `count` operations are told: some by their places, the others by their number.
fn assert_told(list: &str, count: usize) {
    let named = list.matches("drop_table database ").count();
    assert!((1..=16).contains(&named), "{list}");
    match count - named {
        0 => assert!(!list.contains(" more"), "{list}"),
        more => assert!(list.ends_with(&format!(" and {more} more")), "{list}"),
    }
}

/// Many operations with long names: as many are named as fit. Those of a
/// migration are counted apart, because they need something else.
#[test]
fn a_refusal_of_many_operations_fits_and_counts_the_rest() {
    let drops = |alias: &str, count: usize| {
        let drop = |n| format!(r#""{alias}{n}": {{"drop_table": "users", "repo": "main"}}"#);
        (0..count).map(drop).collect::<Vec<_>>().join(", ")
    };
    // The last is all escapes: a quote is one byte here and four in the message.
    for alias in ["table_to_drop_", &"ж".repeat(64), &r#"\""#.repeat(64)] {
        for limit in [MAX_REFUSAL_BYTES, 64 * 1024] {
            let request = batch(&format!("{{{}}}", drops(alias, 40)));
            assert_told(&message(&request, true, limit).expect("a refusal"), 40);

            for (bare, migrated) in [(20, 1), (1, 20)] {
                let drops = drops(alias, bare);
                let migration = format!(r#""migrate": {}"#, drops_applied("", migrated));
                for queries in [
                    format!("{{{drops}, {migration}}}"),
                    format!("{{{migration}, {drops}}}"),
                ] {
                    let message = message(&batch(&queries), true, limit).expect("a refusal");
                    let kinds = message.split_once("; a migration cannot hold");
                    let (to_confirm, to_move) = kinds.unwrap_or_else(|| panic!("{message}"));
                    assert_told(to_confirm, bare);
                    assert_told(to_move, migrated);
                }
            }
        }
    }
}
