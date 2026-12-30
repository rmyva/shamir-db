//! Batch request and operation lowering.

use super::{
    default_limits, lower_alias_array, lower_filter, lower_filter_value, lower_insert, lower_path,
    lower_query_value, lower_read, lower_scopes, lower_table, lower_type, repo_from, shape,
};
use crate::named::model::Names;
use crate::{NamedError, NamedErrorKind};
use serde_json::Value;

pub(super) fn lower_batch(
    value: &Value,
    path: &str,
    repo: &str,
    names: &Names,
    depth: usize,
) -> Result<serde_json::Map<String, Value>, NamedError> {
    let obj = value
        .as_object()
        .ok_or_else(|| shape(path, "expected batch object"))?;
    let mut out = serde_json::Map::new();
    for (key, raw) in obj {
        if key == "name" {
            continue;
        }
        let id = match key.as_str() {
            "id" => 0,
            "transactional" => 2,
            "isolation" => 3,
            "durability" => 4,
            "index_visibility" => 5,
            "visibility_wait" => 6,
            "queries" => 7,
            "return_all" => 8,
            "return_only" => 9,
            "limits" => 10,
            "scopes" => 13,
            "interner_epochs" | "result_encoding" => {
                return Err(shape(
                    &format!("{path}.{key}"),
                    "retired/tombstoned named member",
                ))
            }
            _ => {
                return Err(shape(
                    &format!("{path}.{key}"),
                    "unknown BatchRequest member",
                ))
            }
        };
        let lowered = if key == "queries" {
            lower_queries(raw, &format!("{path}.queries"), repo, names, depth + 1)?
        } else if key == "return_only" {
            lower_alias_array(raw, &format!("{path}.return_only"))?
        } else if key == "scopes" {
            lower_scopes(raw, &format!("{path}.scopes"), names)?
        } else {
            lower_type(
                match key.as_str() {
                    "id" => "QueryValue",
                    "visibility_wait" => "VisibilityWait",
                    "limits" => "BatchLimits",
                    "isolation" => "IsolationLevel",
                    "durability" => "RequestDurability",
                    "index_visibility" => "IndexVisibility",
                    _ => "",
                },
                raw,
                &format!("{path}.{key}"),
                repo,
                names,
                false,
                depth + 1,
            )?
        };
        out.insert(id.to_string(), lowered);
    }
    if !out.contains_key("0") {
        out.insert("0".into(), Value::from(0));
    }
    if !out.contains_key("2") {
        out.insert("2".into(), Value::Bool(false));
    }
    if !out.contains_key("7") {
        out.insert("7".into(), Value::Object(serde_json::Map::new()));
    }
    if !out.contains_key("8") {
        out.insert("8".into(), Value::Bool(true));
    }
    if !out.contains_key("10") {
        out.insert("10".into(), default_limits());
    }
    if !out.contains_key("13") {
        let mut scopes = Vec::new();
        for (r, scope) in &names.repos {
            if let Some(inc) = scope.incarnation {
                scopes.push(Value::Array(vec![
                    Value::String(r.clone()),
                    Value::Array(inc.iter().map(|b| Value::from(*b)).collect()),
                ]));
            }
        }
        if !scopes.is_empty() {
            out.insert("13".into(), Value::Array(scopes));
        }
    }
    Ok(out)
}
fn lower_queries(
    value: &Value,
    path: &str,
    repo: &str,
    names: &Names,
    depth: usize,
) -> Result<Value, NamedError> {
    let map = value
        .as_object()
        .ok_or_else(|| shape(path, "expected query map"))?;
    if map.len() > 1000 {
        return Err(shape(path, "queries exceeds 1000-entry cap"));
    }
    let mut out = serde_json::Map::new();
    for (slot, (alias, entry)) in map.iter().enumerate() {
        let n = alias.strip_prefix('@').unwrap_or(alias);
        let slot = if n.bytes().all(|b| b.is_ascii_digit()) {
            return Err(shape(
                &format!("{path}.{alias}"),
                "decimal aliases are forbidden in named form",
            ));
        } else {
            slot
        };
        let item = lower_entry(entry, &format!("{path}.{alias}"), repo, names, depth + 1)?;
        out.insert(slot.to_string(), item);
    }
    Ok(Value::Object(out))
}
pub(super) fn lower_entry(
    value: &Value,
    path: &str,
    repo: &str,
    names: &Names,
    depth: usize,
) -> Result<Value, NamedError> {
    let obj = value
        .as_object()
        .ok_or_else(|| shape(path, "expected query entry object"))?;
    let meta = ["return_result", "after", "when", "abort_on_skip"];
    let op_keys: Vec<_> = obj.keys().filter(|k| !meta.contains(&k.as_str())).collect();
    if op_keys.len() != 1 {
        return Err(shape(
            path,
            "QueryEntry requires exactly one BatchOp discriminator",
        ));
    }
    let op = op_keys[0].as_str();
    let payload = &obj[op];
    let mut out = serde_json::Map::new();
    out.insert(
        "0".into(),
        lower_batch_op(op, payload, path, repo, names, depth + 1)?,
    );
    out.insert(
        "1".into(),
        obj.get("return_result")
            .cloned()
            .unwrap_or(Value::Bool(true)),
    );
    if let Some(after) = obj.get("after") {
        out.insert(
            "2".into(),
            lower_alias_array(after, &format!("{path}.after"))?,
        );
    }
    if let Some(when) = obj.get("when") {
        out.insert(
            "3".into(),
            lower_filter(when, &format!("{path}.when"), repo, names, depth + 1)?,
        );
    }
    if obj.get("abort_on_skip") == Some(&Value::Bool(true)) {
        out.insert("4".into(), Value::Bool(true));
    }
    Ok(Value::Object(out))
}
pub(super) fn lower_batch_op(
    op: &str,
    payload: &Value,
    path: &str,
    repo: &str,
    names: &Names,
    depth: usize,
) -> Result<Value, NamedError> {
    let row = crate::tables::generated::variant("BatchOp", op)
        .ok_or_else(|| shape(path, &format!("unknown BatchOp {op}")))?;
    let ty = row.fields.first().map(|f| f.ty).unwrap_or("");
    let repo = repo_from(payload).unwrap_or(repo);
    let lowered = match op {
        "from" => lower_read(payload, path, repo, names, depth + 1)?,
        "insert_into" => lower_insert(payload, path, repo, names, depth + 1)?,
        "update" | "set" => lower_type(ty, payload, path, repo, names, true, depth + 1)?,
        "delete_from" => lower_type(ty, payload, path, repo, names, true, depth + 1)?,
        "batch" => lower_subbatch(payload, path, repo, names, depth + 1)?,
        "for_each" => lower_foreach(payload, path, repo, names, depth + 1)?,
        _ => lower_type(ty, payload, path, repo, names, false, depth + 1)?,
    };
    let mut map = serde_json::Map::new();
    map.insert(row.id.to_string(), lowered);
    Ok(Value::Object(map))
}
pub(super) fn lower_read(
    value: &Value,
    path: &str,
    repo: &str,
    names: &Names,
    depth: usize,
) -> Result<Value, NamedError> {
    let obj = value
        .as_object()
        .ok_or_else(|| shape(path, "expected ReadQuery"))?;
    let mut out = serde_json::Map::new();
    for (k, v) in obj {
        let id = match k.as_str() {
            "from" => 0,
            "select" => 1,
            "where" => 2,
            "group_by" => 3,
            "order_by" => 4,
            "pagination" => 5,
            "count_total" => 6,
            "temporal" => 7,
            "with_version" => 8,
            "explain" => 9,
            _ => return Err(shape(&format!("{path}.{k}"), "unknown ReadQuery member")),
        };
        let lowered = if k == "where" {
            lower_filter(v, &format!("{path}.where"), repo, names, depth + 1)?
        } else {
            lower_type(
                match k.as_str() {
                    "from" => "TableRef",
                    "select" => "Select",
                    "group_by" => "GroupBy",
                    "order_by" => "OrderBy",
                    "pagination" => "Pagination",
                    "temporal" => "Temporal",
                    _ => "",
                },
                v,
                &format!("{path}.{k}"),
                repo,
                names,
                false,
                depth + 1,
            )?
        };
        out.insert(id.to_string(), lowered);
    }
    Ok(Value::Object(out))
}
pub(super) fn lower_insert(
    value: &Value,
    path: &str,
    repo: &str,
    names: &Names,
    depth: usize,
) -> Result<Value, NamedError> {
    let obj = value
        .as_object()
        .ok_or_else(|| shape(path, "expected InsertOp"))?;
    let target = repo_from(obj.get("insert_into").unwrap_or(&Value::Null)).unwrap_or(repo);
    let mut out = serde_json::Map::new();
    for (k, v) in obj {
        let id = match k.as_str() {
            "insert_into" => 0,
            "records_idmsgpack" => 2,
            "select" => 3,
            "on_conflict" => 4,
            "values" => {
                return Err(shape(
                    &format!("{path}.values"),
                    "retired values member; use records_idmsgpack",
                ))
            }
            _ => return Err(shape(&format!("{path}.{k}"), "unknown InsertOp member")),
        };
        let lowered = if k == "insert_into" {
            lower_table(v, &format!("{path}.insert_into"))?
        } else if k == "records_idmsgpack" {
            let arr = v
                .as_array()
                .ok_or_else(|| shape(&format!("{path}.records_idmsgpack"), "expected array"))?;
            Value::Array(
                arr.iter()
                    .enumerate()
                    .map(|(i, row)| {
                        if let Some(s) = row.as_str() {
                            decode_base64url(s, &format!("{path}.records_idmsgpack[{i}]"))
                        } else {
                            Err(shape(
                                &format!("{path}.records_idmsgpack[{i}]"),
                                "row must be unpadded base64url text",
                            ))
                        }
                    })
                    .collect::<Result<Vec<_>, _>>()?,
            )
        } else {
            lower_type(
                match k.as_str() {
                    "select" => "InsertSelect",
                    _ => "InsertConflict",
                },
                v,
                &format!("{path}.{k}"),
                target,
                names,
                true,
                depth + 1,
            )?
        };
        out.insert(id.to_string(), lowered);
    }
    Ok(Value::Object(out))
}
fn lower_subbatch(
    value: &Value,
    path: &str,
    repo: &str,
    names: &Names,
    depth: usize,
) -> Result<Value, NamedError> {
    let obj = value
        .as_object()
        .ok_or_else(|| shape(path, "expected SubBatchOp"))?;
    let mut out = serde_json::Map::new();
    for (k, v) in obj {
        match k.as_str() {
            "batch" => {
                out.insert(
                    "0".into(),
                    Value::Object(lower_batch(
                        v,
                        &format!("{path}.batch"),
                        repo,
                        names,
                        depth + 1,
                    )?),
                );
            }
            "bind" => {
                let map = v
                    .as_object()
                    .ok_or_else(|| shape(&format!("{path}.bind"), "expected bind object"))?;
                let mut bind = serde_json::Map::new();
                for (i, (k, v)) in map.iter().enumerate() {
                    bind.insert(
                        i.to_string(),
                        lower_filter_value(v, &format!("{path}.bind.{k}"), repo, names, depth + 1)?,
                    );
                }
                out.insert("1".into(), Value::Object(bind));
            }
            _ => return Err(shape(&format!("{path}.{k}"), "unknown SubBatchOp member")),
        }
    }
    Ok(Value::Object(out))
}
fn lower_foreach(
    value: &Value,
    path: &str,
    repo: &str,
    names: &Names,
    depth: usize,
) -> Result<Value, NamedError> {
    let obj = value
        .as_object()
        .ok_or_else(|| shape(path, "expected ForEachOp"))?;
    if obj.contains_key("batch") {
        return Err(shape(
            path,
            "ForEachOp public member is for_each, not batch",
        ));
    }
    let mut out = serde_json::Map::new();
    for (k, v) in obj {
        let id = match k.as_str() {
            "over" => 0,
            "bind_row" => 1,
            "for_each" => 2,
            _ => return Err(shape(&format!("{path}.{k}"), "unknown ForEachOp member")),
        };
        let val = if k == "over" {
            lower_filter_value(v, &format!("{path}.over"), repo, names, depth + 1)?
        } else if k == "for_each" {
            Value::Object(lower_batch(
                v,
                &format!("{path}.for_each"),
                repo,
                names,
                depth + 1,
            )?)
        } else {
            Value::from(0)
        };
        out.insert(id.to_string(), val);
    }
    Ok(Value::Object(out))
}
