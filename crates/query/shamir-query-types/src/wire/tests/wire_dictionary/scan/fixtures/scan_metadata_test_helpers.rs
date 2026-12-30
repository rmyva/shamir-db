//! Focused wire-dictionary contract checks for request scopes and response
//! overrides.

fn type_entry(name: &str) -> serde_json::Value {
    super::super::wire_dictionary_scan_authorization::snapshot_json()
        .expect("wire dictionary parses")
        .get("types")
        .and_then(|types| types.get(name))
        .unwrap_or_else(|| panic!("wire dictionary has no {name} entry"))
        .clone()
}

fn variant<'a>(ty: &'a serde_json::Value, name: &str) -> &'a serde_json::Value {
    ty.get("variants")
        .and_then(serde_json::Value::as_array)
        .and_then(|variants| variants.iter().find(|entry| entry["name"] == name))
        .unwrap_or_else(|| panic!("wire dictionary has no {name} variant"))
}

fn field_names(variant: &serde_json::Value) -> Vec<&str> {
    variant["fields"]
        .as_array()
        .expect("variant fields array")
        .iter()
        .map(|field| field["name"].as_str().expect("field name"))
        .collect()
}

#[test]
fn db_request_scope_fields_are_exact_and_keep_derived_order() {
    let request = type_entry("DbRequest");
    assert_eq!(request["impl"], "derived");
    assert_eq!(
        request["wire_shape"],
        serde_json::json!({
            "kind": "numeric-external-enum",
            "unit": "bare-unsigned-id",
            "payload": "one-entry-map",
            "payload_members": "unsigned-positional-map"
        })
    );

    let expected_scope_shape = serde_json::json!({
        "kind": "array-of-tuples",
        "tuple": ["repo:str", "incarnation:bin16"],
        "incarnation_marker": "bin",
        "incarnation_length": 16
    });
    for (name, id, expected_fields) in [
        (
            "CreateCursor",
            17,
            vec!["query_version", "db", "query", "page_size", "scopes"],
        ),
        (
            "GetRecord",
            22,
            vec!["db", "repo", "table", "key", "scopes"],
        ),
    ] {
        let entry = variant(&request, name);
        let fields = entry["fields"].as_array().expect("derived variant fields");
        assert_eq!(entry["id"], id, "{name}");
        assert_eq!(field_names(entry), expected_fields, "{name}");
        let scope = fields.last().expect("scope field is last");
        assert_eq!(scope["name"], "scopes", "{name}");
        assert_eq!(scope["wire"], "scopes", "{name}");
        assert_eq!(scope["type"], "Vec<ScopeTable>", "{name}");
        assert_eq!(
            scope["serde"],
            serde_json::json!([{"name": "with", "value": "scope_table_wire"}]),
            "{name}"
        );
        assert_eq!(scope["wire_shape"], expected_scope_shape, "{name}");
    }
}

#[test]
fn db_response_timeout_and_error_overrides_are_pinned() {
    let response = type_entry("DbResponse");
    assert_eq!(response["impl"], "hand_written");
    assert_eq!(
        response["wire_shape"],
        serde_json::json!({
            "kind": "numeric-external-enum",
            "unit": "bare-unsigned-id",
            "payload": "one-entry-map",
            "payload_members": "unsigned-positional-map",
            "overrides": {"2": "four-member-numeric-map", "14": "flat-WireFault"}
        })
    );

    let timeout = variant(&response, "AsOfVisibilityTimeout");
    assert_eq!(timeout["id"], 2);
    assert_eq!(
        field_names(timeout),
        vec!["fault", "requested", "visible_through", "blocking_version"]
    );
    assert_eq!(
        timeout["fields"][0]["type"],
        "Box<crate::wire::WireFault>"
    );
    assert_eq!(
        timeout["wire_shape"],
        serde_json::json!({
            "kind": "numeric-member-map",
            "keys": "unsigned-positional",
            "members": {
                "0": "fault",
                "1": "requested",
                "2": "visible_through",
                "3": "blocking_version"
            }
        })
    );

    let error = variant(&response, "Error");
    assert_eq!(error["id"], 14);
    assert_eq!(error["fields"][0]["type"], "Box<crate::wire::WireFault>");
    assert_eq!(field_names(error), vec!["fault"]);
    assert_eq!(
        error["wire_shape"],
        serde_json::json!({"kind": "flat-value", "type": "WireFault", "member_id": 14})
    );
}
