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
            "drop_table at $.batch.queries.first, ",
            r#"drop_group at $.batch.queries["my loop"].for_each.queries.inner.batch.queries.group"#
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
    let expected = r#"not confirmed: add "hmac": "confirm" to kick_sessions at $"#;
    assert_eq!(message(kick, true, 4096).as_deref(), Some(expected));
    assert_eq!(message(kick, false, 4096), None);
}

/// The server looks at the migration it plans, not at those that have run nor
/// at later ones.
#[test]
fn only_the_next_migration_is_looked_at() {
    let planned = message(&plan_three_drops(), true, 4096).expect("a refusal");
    let place = "drop_table at $.batch.queries.migrate.payload.migrations[1].operations[0]";
    assert!(planned.ends_with(&format!(": {place}")), "{planned}");

    // The word does not help in it.
    let applied = message(&apply_a_drop(r#", "hmac": "confirm""#), true, 4096);
    assert!(applied
        .expect("a refusal")
        .contains("a migration cannot hold"));
}

/// `count` operations are told: some by their places, the others by their number.
fn assert_told(list: &str, count: usize) {
    let named = list.matches("drop_table at ").count();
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
