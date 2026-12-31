//! Schema migrations that drop a table, which no migration may do.

const TARGET: &str = r#""protocol_version": 1,
    "target": {"database_identity": "8DfbjXLth7APvt3qQPgtf"}"#;

const CHECKSUM: &str = r#"{"$bin": "BQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQU"}"#;

/// Migration number `ordinal` with some drops; `hmac` is what each has beside the
/// table, such as `, "hmac": "confirm"`.
fn migration(ordinal: u64, hmac: &str, drops: usize) -> String {
    let drop = format!(
        r#"{{
            "operation": "drop_table",
            "payload": {{"drop_table": "users", "repo": "main"{hmac}}}
        }}"#
    );
    let drops = vec![drop; drops].join(", ");
    format!(
        r#"{{
            "metadata": {{
                "id": "m{ordinal}",
                "ordinal": {ordinal},
                "display_name": "number {ordinal}",
                "canonical_version": 1
            }},
            "function_dependencies": [],
            "operations": [{drops}],
            "checksum": {CHECKSUM}
        }}"#
    )
}

fn entry(operation: &str, payload: &str) -> String {
    format!(
        r#"{{
            "application_schema": true,
            "operation": "{operation}",
            "payload": {{{TARGET}, {payload}}}
        }}"#
    )
}

fn request(entry: &str) -> String {
    format!(
        r#"{{
            "op": "execute",
            "query_version": 5,
            "db": "app",
            "batch": {{"id": 1, "queries": {{"migrate": {entry}}}}}
        }}"#
    )
}

/// The first migration, to be run.
pub(in crate::engine::server::jack::tests) fn apply_a_drop(hmac: &str) -> String {
    request(&drops_applied(hmac, 1))
}

/// The entry of a batch that runs the first migration, with so many drops.
pub(in crate::engine::server::jack::tests) fn drops_applied(hmac: &str, drops: usize) -> String {
    let migration = migration(1, hmac, drops);
    entry(
        "apply_application_schema_migration",
        &format!(
            r#""expected_predecessor": {{
                "ordinal": 0,
                "checksum": {{"$bin": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"}}
            }},
            "expected_fence_generation": 4,
            "migration": {migration}"#
        ),
    )
}

/// Three migrations, of which the first has run.
pub(in crate::engine::server::jack::tests) fn plan_three_drops() -> String {
    let migrations = [1, 2, 3].map(|ordinal| migration(ordinal, "", 1));
    let migrations = migrations.join(", ");
    request(&entry(
        "application_schema_plan",
        &format!(
            r#""expected_predecessor": {{
                "migration_id": "m1",
                "ordinal": 1,
                "checksum": {CHECKSUM}
            }},
            "migrations": [{migrations}]"#
        ),
    ))
}
