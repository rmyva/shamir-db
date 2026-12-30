//! Wire-dictionary snapshot pin of the [`IDS`] table: every constant must
//! equal the dictionary number of the matching entry in
//! `docs/guide-docs/client-server-protocol-spec/wire-dictionary.json` —
//! the explicit number where the list carries one, the declaration position
//! otherwise. The constants of retired numbers must be in `reserved`.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use super::super::numeric_caps::IDS;

/// Resolve the wire-dictionary snapshot path from the crate root ancestors.
fn snapshot_file() -> Result<PathBuf, String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .ok_or_else(|| "repository root unavailable".to_string())?;
    Ok(root.join("docs/guide-docs/client-server-protocol-spec/wire-dictionary.json"))
}

/// Parse the snapshot once for the pin test.
fn snapshot_json() -> Result<&'static serde_json::Value, String> {
    static SNAPSHOT: OnceLock<Result<serde_json::Value, String>> = OnceLock::new();
    match SNAPSHOT.get_or_init(|| {
        let path = snapshot_file()?;
        let text = std::fs::read_to_string(&path)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        serde_json::from_str(&text)
            .map_err(|error| format!("cannot parse {}: {error}", path.display()))
    }) {
        Ok(value) => Ok(value),
        Err(error) => Err(error.clone()),
    }
}

#[test]
fn id_table_matches_wire_dictionary_declaration_positions() {
    let json = snapshot_json().expect("wire-dictionary snapshot");
    let types = json.get("types").expect("snapshot types table");

    let mut failures = Vec::new();

    // (type, list key, declared name, pinned constant) — each constant must
    // equal the entry's dictionary number: the explicit `id` where the list
    // carries one, the declaration position otherwise.
    let list_pins: [(&str, &str, &str, u64); 31] = [
        ("DbRequest", "variants", "Ping", IDS.db_request_ping),
        ("DbRequest", "variants", "Execute", IDS.db_request_execute),
        (
            "DbRequest",
            "variants",
            "TxExecute",
            IDS.db_request_tx_execute,
        ),
        ("BatchRequest", "fields", "id", IDS.batch_request_id),
        (
            "BatchRequest",
            "fields",
            "transactional",
            IDS.batch_request_transactional,
        ),
        (
            "BatchRequest",
            "fields",
            "isolation",
            IDS.batch_request_isolation,
        ),
        (
            "BatchRequest",
            "fields",
            "durability",
            IDS.batch_request_durability,
        ),
        (
            "BatchRequest",
            "fields",
            "index_visibility",
            IDS.batch_request_index_visibility,
        ),
        (
            "BatchRequest",
            "fields",
            "visibility_wait",
            IDS.batch_request_visibility_wait,
        ),
        (
            "BatchRequest",
            "fields",
            "queries",
            IDS.batch_request_queries,
        ),
        (
            "BatchRequest",
            "fields",
            "return_all",
            IDS.batch_request_return_all,
        ),
        (
            "BatchRequest",
            "fields",
            "return_only",
            IDS.batch_request_return_only,
        ),
        ("BatchRequest", "fields", "limits", IDS.batch_request_limits),
        ("QueryEntry", "fields", "op", IDS.query_entry_op),
        (
            "QueryEntry",
            "fields",
            "return_result",
            IDS.query_entry_return_result,
        ),
        ("QueryEntry", "fields", "after", IDS.query_entry_after),
        ("QueryEntry", "fields", "when", IDS.query_entry_when),
        (
            "QueryEntry",
            "fields",
            "abort_on_skip",
            IDS.query_entry_abort_on_skip,
        ),
        ("BatchOp", "variants", "Insert", IDS.batch_op_insert),
        ("BatchOp", "variants", "Batch", IDS.batch_op_batch),
        ("BatchOp", "variants", "ForEach", IDS.batch_op_for_each),
        ("BatchOp", "variants", "CancelTx", IDS.batch_op_cancel_tx),
        ("SubBatchOp", "fields", "batch", IDS.sub_batch_op_batch),
        ("SubBatchOp", "fields", "bind", IDS.sub_batch_op_bind),
        ("ForEachOp", "fields", "over", IDS.foreach_over),
        ("ForEachOp", "fields", "bind_row", IDS.foreach_bind_row),
        ("ForEachOp", "fields", "batch", IDS.foreach_op_batch),
        (
            "InsertOp",
            "fields",
            "insert_into",
            IDS.insert_op_insert_into,
        ),
        (
            "InsertOp",
            "fields",
            "records_idmsgpack",
            IDS.insert_op_records_idmsgpack,
        ),
        (
            "SubscriptionPush",
            "fields",
            "data",
            IDS.subscription_push_data,
        ),
        ("FilterValue", "variants", "Int", IDS.filter_value_int),
    ];

    // Execute/TxExecute payload struct fields live on the DbRequest variant
    // entries' nested `fields` declaration list.
    let variant_field_pins: [(&str, &str, &str, u64); 7] = [
        (
            "DbRequest",
            "Execute",
            "query_version",
            IDS.execute_query_version_field,
        ),
        ("DbRequest", "Execute", "db", IDS.execute_db_field),
        ("DbRequest", "Execute", "batch", IDS.execute_batch_field),
        (
            "DbRequest",
            "TxExecute",
            "query_version",
            IDS.tx_execute_query_version_field,
        ),
        ("DbRequest", "TxExecute", "db", IDS.tx_execute_db_field),
        (
            "DbRequest",
            "TxExecute",
            "tx_handle",
            IDS.tx_execute_tx_handle_field,
        ),
        (
            "DbRequest",
            "TxExecute",
            "batch",
            IDS.tx_execute_batch_field,
        ),
    ];

    for (type_name, list_key, entry_name, pinned) in list_pins {
        pin_list_position(
            types,
            type_name,
            list_key,
            entry_name,
            pinned,
            &mut failures,
        );
    }
    for (type_name, variant_name, field_name, pinned) in variant_field_pins {
        pin_variant_field(
            types,
            type_name,
            variant_name,
            field_name,
            pinned,
            &mut failures,
        );
    }
    for (type_name, member, retired) in [
        ("BatchRequest", "name", IDS.batch_request_name),
        (
            "BatchRequest",
            "interner_epochs",
            IDS.batch_request_interner_epochs,
        ),
        (
            "BatchRequest",
            "result_encoding",
            IDS.batch_request_result_encoding,
        ),
        ("InsertOp", "values", IDS.insert_op_values_tombstone),
    ] {
        let reserved = types[type_name]["reserved"].as_array();
        if !reserved.is_some_and(|ids| ids.contains(&retired.into())) {
            failures.push(format!(
                "{type_name}: the number {retired} of the retired {member} is not reserved"
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "snapshot pin failures:\n{}",
        failures.join("\n")
    );
}

/// Pin one constant to an entry's dictionary number in a snapshot list (a
/// variant or field array), recording mismatches in `failures`.
fn pin_list_position(
    types: &serde_json::Value,
    type_name: &str,
    list_key: &str,
    entry_name: &str,
    pinned: u64,
    failures: &mut Vec<String>,
) {
    let entries = types
        .get(type_name)
        .and_then(|ty| ty.get(list_key))
        .and_then(serde_json::Value::as_array);
    let index = declaration_index(entries, entry_name);
    let path = format!("{type_name}.{list_key}");
    report_pin(&path, entry_name, index, pinned, failures);
}

/// Pin one constant to a field's declaration-position index on a DbRequest
/// variant's nested `fields` list.
fn pin_variant_field(
    types: &serde_json::Value,
    type_name: &str,
    variant_name: &str,
    field_name: &str,
    pinned: u64,
    failures: &mut Vec<String>,
) {
    let fields = types
        .get(type_name)
        .and_then(|ty| ty.get("variants"))
        .and_then(serde_json::Value::as_array)
        .and_then(|variants| {
            variants
                .iter()
                .find(|variant| {
                    variant.get("name").and_then(serde_json::Value::as_str) == Some(variant_name)
                })
                .and_then(|variant| variant.get("fields"))
                .and_then(serde_json::Value::as_array)
        });
    let index = declaration_index(fields, field_name);
    let path = format!("{type_name}.{variant_name}.fields");
    report_pin(&path, field_name, index, pinned, failures);
}

/// Find an entry's dictionary number by its `name` member: the explicit
/// number when the list carries one, the array position otherwise.
fn declaration_index(entries: Option<&Vec<serde_json::Value>>, name: &str) -> Option<u64> {
    entries.and_then(|entries| {
        entries
            .iter()
            .position(|entry| entry.get("name").and_then(serde_json::Value::as_str) == Some(name))
            .map(|position| {
                let explicit = ["id", "numeric_id"].iter();
                explicit
                    .filter_map(|key| entries[position].get(key))
                    .find_map(serde_json::Value::as_u64)
                    .unwrap_or(position as u64)
            })
    })
}

/// Record a pin mismatch (or a missing snapshot entry) in `failures`.
fn report_pin(
    path: &str,
    entry_name: &str,
    number: Option<u64>,
    pinned: u64,
    failures: &mut Vec<String>,
) {
    match number {
        None => failures.push(format!("{path} has no entry named {entry_name}")),
        Some(number) if number != pinned => failures.push(format!(
            "{path}.{entry_name} has dictionary number {number} but the table pins {pinned}"
        )),
        Some(_) => {}
    }
}
