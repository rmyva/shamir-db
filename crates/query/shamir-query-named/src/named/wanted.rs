//! Request-specific dictionary demand collection.

use super::{
    model::{NamedRequest, Wanted},
    values::repo_from,
};
use crate::{NamedError, NamedErrorKind};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub(crate) fn wanted(request: &NamedRequest) -> Result<BTreeMap<String, Wanted>, NamedError> {
    let mut out = BTreeMap::new();
    match request.op.as_str() {
        "execute" | "tx_execute" => {
            let batch = request
                .body
                .get("batch")
                .ok_or_else(|| error("$.batch", "missing batch"))?;
            batch_names(batch, "$", &mut out, 0)?;
        }
        "create_cursor" => {
            let query = request
                .body
                .get("query")
                .ok_or_else(|| error("$.query", "missing query"))?;
            let repo = query.get("from").and_then(repo_from).unwrap_or("main");
            query_names(query, out.entry(repo.to_owned()).or_default(), "$.query", 0)?;
        }
        "get_record" => {
            let repo = request
                .body
                .get("repo")
                .and_then(Value::as_str)
                .unwrap_or("main");
            out.entry(repo.to_owned()).or_default();
        }
        _ => {}
    }
    Ok(out)
}

fn batch_names(
    batch: &Value,
    path: &str,
    output: &mut BTreeMap<String, Wanted>,
    depth: usize,
) -> Result<(), NamedError> {
    if depth > 64 {
        return Err(error(path, "request nesting exceeds 64"));
    }
    let object = batch
        .as_object()
        .ok_or_else(|| error(path, "batch must be an object"))?;
    let queries = object
        .get("queries")
        .and_then(Value::as_object)
        .ok_or_else(|| error(&format!("{path}.queries"), "queries must be an object"))?;
    if queries.len() > 1000 {
        return Err(error(
            &format!("{path}.queries"),
            "queries exceeds the 1000-entry cap",
        ));
    }

    for (alias, entry) in queries {
        let entry_path = format!(
            "{path}.queries[{}]",
            serde_json::to_string(alias).unwrap_or_default()
        );
        let members = entry
            .as_object()
            .ok_or_else(|| error(&entry_path, "query entry must be an object"))?;
        let op_keys: Vec<&str> = members
            .keys()
            .map(String::as_str)
            .filter(|key| !matches!(*key, "return_result" | "after" | "when" | "abort_on_skip"))
            .collect();
        if op_keys.len() != 1 {
            return Err(error(
                &entry_path,
                "query entry requires exactly one operation",
            ));
        }
        let op = op_keys[0];
        let payload = &members[op];
        let repo = repo_for_op(op, payload).unwrap_or("main").to_owned();
        let wants = output.entry(repo.clone()).or_default();
        match op {
            "from" => query_names(payload, wants, &entry_path, depth + 1)?,
            "insert_into" => {
                if let Some(rows) = payload.get("values").and_then(Value::as_array) {
                    for (index, row) in rows.iter().enumerate() {
                        collect_map_names(
                            row,
                            &mut wants.write,
                            &format!("{entry_path}.values[{index}]"),
                            depth + 1,
                        )?;
                    }
                }
                if let Some(select) = payload.get("select") {
                    collect_select_names(
                        select,
                        &mut wants.read,
                        &format!("{entry_path}.select"),
                        depth + 1,
                    )?;
                }
            }
            "update" => {
                if let Some(filter) = payload.get("where") {
                    collect_filter_names(
                        filter,
                        &mut wants.read,
                        &format!("{entry_path}.where"),
                        depth + 1,
                    )?;
                }
                if let Some(set) = payload.get("set") {
                    collect_map_names(
                        set,
                        &mut wants.write,
                        &format!("{entry_path}.set"),
                        depth + 1,
                    )?;
                }
            }
            "set" => {
                if let Some(key) = payload.get("key") {
                    collect_map_names(
                        key,
                        &mut wants.write,
                        &format!("{entry_path}.key"),
                        depth + 1,
                    )?;
                }
                if let Some(value) = payload.get("value") {
                    collect_map_names(
                        value,
                        &mut wants.write,
                        &format!("{entry_path}.value"),
                        depth + 1,
                    )?;
                }
            }
            "delete_from" => {
                if let Some(filter) = payload.get("where") {
                    collect_filter_names(
                        filter,
                        &mut wants.read,
                        &format!("{entry_path}.where"),
                        depth + 1,
                    )?;
                }
            }
            "call" => {
                if let Some(params) = payload.get("params") {
                    collect_expression_names(
                        params,
                        &mut wants.read,
                        &format!("{entry_path}.params"),
                        depth + 1,
                    )?;
                }
            }
            "batch" => batch_names(
                payload
                    .get("batch")
                    .ok_or_else(|| error(&entry_path, "nested batch missing"))?,
                &entry_path,
                output,
                depth + 1,
            )?,
            "for_each" => batch_names(
                payload
                    .get("for_each")
                    .ok_or_else(|| error(&entry_path, "for_each body missing"))?,
                &entry_path,
                output,
                depth + 1,
            )?,
            "subscribe" => collect_subscription_names(payload, &entry_path, output, depth + 1)?,
            _ => collect_ddl_names(payload, wants, &entry_path, depth + 1)?,
        }
        if let Some(when) = members.get("when") {
            collect_filter_names(
                when,
                &mut wants.read,
                &format!("{entry_path}.when"),
                depth + 1,
            )?;
        }
    }
    Ok(())
}

fn repo_for_op<'a>(op: &str, payload: &'a Value) -> Option<&'a str> {
    let key = match op {
        "from" => "from",
        "insert_into" => "insert_into",
        "update" => "update",
        "set" => "set",
        "delete_from" => "delete_from",
        _ => "repo",
    };
    payload
        .get(key)
        .and_then(repo_from)
        .or_else(|| payload.get("repo").and_then(Value::as_str))
}

fn query_names(
    query: &Value,
    wants: &mut Wanted,
    path: &str,
    depth: usize,
) -> Result<(), NamedError> {
    if depth > 64 {
        return Err(error(path, "request nesting exceeds 64"));
    }
    if let Some(select) = query.get("select") {
        collect_select_names(
            select,
            &mut wants.read,
            &format!("{path}.select"),
            depth + 1,
        )?;
    }
    if let Some(filter) = query.get("where") {
        collect_filter_names(filter, &mut wants.read, &format!("{path}.where"), depth + 1)?;
    }
    if let Some(group) = query.get("group_by") {
        collect_filter_names(
            group,
            &mut wants.read,
            &format!("{path}.group_by"),
            depth + 1,
        )?;
    }
    if let Some(order) = query.get("order_by") {
        collect_filter_names(
            order,
            &mut wants.read,
            &format!("{path}.order_by"),
            depth + 1,
        )?;
    }
    Ok(())
}

fn collect_select_names(
    value: &Value,
    names: &mut BTreeSet<String>,
    path: &str,
    depth: usize,
) -> Result<(), NamedError> {
    if depth > 64 {
        return Err(error(path, "request nesting exceeds 64"));
    }
    if let Some(items) = value.get("items").and_then(Value::as_array) {
        for (index, item) in items.iter().enumerate() {
            if let Some(field) = item.get("path") {
                collect_path(field, names, &format!("{path}.items[{index}].path"))?;
            }
            if let Some(field) = item.get("field") {
                collect_path(field, names, &format!("{path}.items[{index}].field"))?;
            }
            if let Some(args) = item.get("args") {
                collect_expression_names(
                    args,
                    names,
                    &format!("{path}.items[{index}].args"),
                    depth + 1,
                )?;
            }
        }
    }
    Ok(())
}

fn collect_filter_names(
    value: &Value,
    names: &mut BTreeSet<String>,
    path: &str,
    depth: usize,
) -> Result<(), NamedError> {
    if depth > 64 {
        return Err(error(path, "request nesting exceeds 64"));
    }
    match value {
        Value::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                collect_filter_names(item, names, &format!("{path}[{i}]"), depth + 1)?;
            }
        }
        Value::Object(object) => {
            if object.get("op").is_some() {
                if let Some(field) = object.get("field") {
                    collect_path(field, names, &format!("{path}.field"))?;
                }
                for key in ["filter", "filters", "having"] {
                    if let Some(child) = object.get(key) {
                        collect_filter_names(child, names, &format!("{path}.{key}"), depth + 1)?;
                    }
                }
                for key in [
                    "value",
                    "values",
                    "from",
                    "to",
                    "left",
                    "right",
                    "expr_args",
                ] {
                    if let Some(child) = object.get(key) {
                        collect_expression_names(
                            child,
                            names,
                            &format!("{path}.{key}"),
                            depth + 1,
                        )?;
                    }
                }
            } else {
                collect_expression_names(value, names, path, depth + 1)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn collect_expression_names(
    value: &Value,
    names: &mut BTreeSet<String>,
    path: &str,
    depth: usize,
) -> Result<(), NamedError> {
    if depth > 64 {
        return Err(error(path, "request nesting exceeds 64"));
    }
    match value {
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                collect_expression_names(item, names, &format!("{path}[{index}]"), depth + 1)?;
            }
        }
        Value::Object(object) => {
            if let Some(reference) = object.get("$ref") {
                collect_path(reference, names, &format!("{path}.$ref"))?;
            }
            if let Some(function) = object.get("$fn") {
                if let Some(args) = function.get("args") {
                    collect_expression_names(args, names, &format!("{path}.$fn.args"), depth + 1)?;
                }
            }
            if let Some(expression) = object.get("$expr") {
                if let Some(args) = expression.get("args") {
                    collect_expression_names(
                        args,
                        names,
                        &format!("{path}.$expr.args"),
                        depth + 1,
                    )?;
                }
            }
            if let Some(condition) = object.get("$cond") {
                if let Some(filter) = condition.get("if") {
                    collect_filter_names(filter, names, &format!("{path}.$cond.if"), depth + 1)?;
                }
                for key in ["then", "else"] {
                    if let Some(child) = condition.get(key) {
                        collect_expression_names(
                            child,
                            names,
                            &format!("{path}.$cond.{key}"),
                            depth + 1,
                        )?;
                    }
                }
            }
        }
        _ => {}
    }
    Ok(())
}

fn collect_map_names(
    value: &Value,
    names: &mut BTreeSet<String>,
    path: &str,
    depth: usize,
) -> Result<(), NamedError> {
    if depth > 64 {
        return Err(error(path, "request nesting exceeds 64"));
    }
    match value {
        Value::Object(object) => {
            for (key, child) in object {
                names.insert(key.clone());
                collect_map_names(child, names, &format!("{path}.{key}"), depth + 1)?;
            }
        }
        Value::Array(items) => {
            for (index, child) in items.iter().enumerate() {
                collect_map_names(child, names, &format!("{path}[{index}]"), depth + 1)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn collect_path(value: &Value, names: &mut BTreeSet<String>, path: &str) -> Result<(), NamedError> {
    let segments = value
        .as_array()
        .ok_or_else(|| error(path, "field path must be a nonempty array of text segments"))?;
    if segments.is_empty() {
        return Err(error(path, "field path cannot be empty"));
    }
    for (index, segment) in segments.iter().enumerate() {
        names.insert(
            segment
                .as_str()
                .ok_or_else(|| error(&format!("{path}[{index}]"), "field segment must be text"))?
                .to_owned(),
        );
    }
    Ok(())
}

fn collect_subscription_names(
    value: &Value,
    path: &str,
    output: &mut BTreeMap<String, Wanted>,
    depth: usize,
) -> Result<(), NamedError> {
    if let Some(sources) = value.get("subscribe").and_then(Value::as_array) {
        for (index, source) in sources.iter().enumerate() {
            let repo = source
                .get("table")
                .and_then(repo_from)
                .unwrap_or("main")
                .to_owned();
            let wants = output.entry(repo).or_default();
            if let Some(filter) = source.get("filter") {
                collect_filter_names(
                    filter,
                    &mut wants.read,
                    &format!("{path}.subscribe[{index}].filter"),
                    depth + 1,
                )?;
            }
        }
    }
    if let Some(deliver) = value.get("deliver") {
        if let Some(batch) = deliver.get("batch").and_then(|b| b.get("batch")) {
            batch_names(batch, &format!("{path}.deliver.batch"), output, depth + 1)?;
        }
        if let Some(call) = deliver.get("call") {
            let repo = call
                .get("repo")
                .and_then(Value::as_str)
                .unwrap_or("main")
                .to_owned();
            collect_expression_names(
                call.get("params").unwrap_or(&Value::Null),
                &mut output.entry(repo).or_default().read,
                &format!("{path}.deliver.call.params"),
                depth + 1,
            )?;
        }
    }
    Ok(())
}

fn collect_ddl_names(
    value: &Value,
    wants: &mut Wanted,
    path: &str,
    depth: usize,
) -> Result<(), NamedError> {
    if depth > 64 {
        return Err(error(path, "request nesting exceeds 64"));
    }
    for key in ["fields", "include", "schema", "path", "target", "ref_field"] {
        if let Some(paths) = value.get(key) {
            if let Some(items) = paths.as_array() {
                for (index, item) in items.iter().enumerate() {
                    collect_path(item, &mut wants.write, &format!("{path}.{key}[{index}]"))?;
                }
            } else if paths.is_array() {
                collect_path(paths, &mut wants.write, &format!("{path}.{key}"))?;
            }
        }
    }
    Ok(())
}

fn error(path: &str, message: &str) -> NamedError {
    NamedError::at(NamedErrorKind::Shape, path, message)
}
