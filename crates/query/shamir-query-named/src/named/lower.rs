//! Generated-schema lowering entry points and request-root adapters.

mod batch;
#[path = "lower/codec.rs"]
pub(super) mod codec;
mod values;

use self::batch::{lower_batch_op, lower_entry, lower_insert, lower_read};
pub(super) use self::values::{
    default_limits, dict, dict_at, lower_alias_array, lower_filter, lower_filter_value, lower_path,
    lower_query_value, lower_scopes, lower_table, repo_from, shape,
};
use super::{
    model::{NamedRequest, Names},
    wanted,
};
use crate::{NamedError, NamedErrorKind};
use serde_json::Value;
use std::collections::BTreeSet;

pub(super) fn lower_request_payload(
    request: &str,
    value: &Value,
    names: &Names,
) -> Result<Value, NamedError> {
    let root =
        crate::tables::generated::ty("DbRequest").ok_or_else(|| dict("DbRequest table missing"))?;
    let variant = root
        .variants
        .iter()
        .find(|v| v.name == request)
        .ok_or_else(|| shape("$", "unknown DbRequest op"))?;
    let mut effective = names.clone();
    let requested = wanted::wanted(&NamedRequest {
        op: request.to_owned(),
        body: value.clone(),
    })
    .unwrap_or_default();
    let mut missing = BTreeSet::new();
    for (repo, wants) in requested {
        for field in wants.read {
            if effective.field(&repo, &field).is_none() && !wants.write.contains(&field) {
                missing.insert((repo.clone(), field));
            }
        }
    }
    let mut absent = u64::MAX;
    for (repo, field) in missing {
        effective
            .repos
            .entry(repo)
            .or_default()
            .fields
            .insert(field, absent);
        absent = absent.saturating_sub(1);
    }
    if variant.shape == "newtype" {
        let ty = variant.fields.first().map(|f| f.ty).unwrap_or("");
        return lower_type(
            ty,
            value,
            &format!("$.{request}"),
            "main",
            &effective,
            false,
            0,
        );
    }
    let object = value
        .as_object()
        .ok_or_else(|| shape(&format!("$.{request}"), "expected payload object"))?;
    let mut output = serde_json::Map::new();
    for (key, raw) in object {
        if key == "op" {
            continue;
        }
        let field = variant
            .fields
            .iter()
            .find(|f| f.name == key)
            .ok_or_else(|| shape(&format!("$.{key}"), "unknown request member"))?;
        let repo = if key == "repo" {
            raw.as_str().unwrap_or("main")
        } else {
            "main"
        };
        let lowered = if raw.is_null() {
            Value::Null
        } else {
            lower_type(
                field.ty,
                raw,
                &format!("$.{key}"),
                repo,
                &effective,
                false,
                0,
            )?
        };
        output.insert(field.index.to_string(), lowered);
    }
    if matches!(
        request,
        "execute"
            | "tx_execute"
            | "create_cursor"
            | "wait_for_visibility"
            | "tx_begin"
            | "tx_commit"
    ) && !output.contains_key("0")
    {
        output.insert("0".into(), Value::from(0));
    }
    Ok(Value::Object(output))
}

pub(super) fn encode_tree(
    value: &Value,
    path: &str,
    depth: usize,
    out: &mut Vec<u8>,
) -> Result<(), NamedError> {
    if depth > 64 {
        return Err(shape(path, "numeric request nesting exceeds 64"));
    }
    if let Some(bytes) = super::encode::is_bin(value) {
        let raw: Vec<u8> = bytes
            .iter()
            .map(|v| {
                v.as_u64()
                    .and_then(|n| u8::try_from(n).ok())
                    .ok_or_else(|| shape(path, "binary byte out of range"))
            })
            .collect::<Result<_, _>>()?;
        write_bin(&raw, out);
        return Ok(());
    }
    if let Some(text) = super::encode::sentinel(value, super::encode::FLOAT_SENTINEL) {
        let f = match text {
            "NaN" => f64::NAN,
            "Infinity" => f64::INFINITY,
            "-Infinity" => f64::NEG_INFINITY,
            "-0" => -0.0,
            other => other
                .parse::<f64>()
                .map_err(|_| shape(path, "invalid f64 tag"))?,
        };
        out.push(0xcb);
        out.extend_from_slice(&f.to_bits().to_be_bytes());
        return Ok(());
    }
    let data_map = super::encode::sentinel_map(value, super::encode::DATA_MAP_SENTINEL);
    if let Some(entries) = data_map {
        codec::write_map_header(out, entries.len());
        for (k, v) in entries {
            codec::encode_str(k, out);
            encode_tree(v, &format!("{path}.{k}"), depth + 1, out)?;
        }
        return Ok(());
    }
    match value {
        Value::Null => out.push(0xc0),
        Value::Bool(b) => out.push(if *b { 0xc3 } else { 0xc2 }),
        Value::Number(n) => codec::encode_number_value(n, path, out)?,
        Value::String(s) => codec::encode_str(s, out),
        Value::Array(items) => {
            codec::write_array_header(out, items.len());
            for (i, item) in items.iter().enumerate() {
                encode_tree(item, &format!("{path}[{i}]"), depth + 1, out)?;
            }
        }
        Value::Object(map) => {
            let numeric = map.keys().all(|key| key.parse::<u64>().is_ok());
            if numeric {
                let mut entries: Vec<(u64, &Value)> = map
                    .iter()
                    .map(|(key, value)| (key.parse::<u64>().unwrap_or(0), value))
                    .collect();
                entries.sort_by_key(|(key, _)| *key);
                codec::write_map_header(out, entries.len());
                for (key, value) in entries {
                    codec::encode_u64(key, out);
                    encode_tree(value, &format!("{path}.{key}"), depth + 1, out)?;
                }
            } else {
                codec::write_map_header(out, map.len());
                for (key, value) in map {
                    codec::encode_str(key, out);
                    encode_tree(value, &format!("{path}.{key}"), depth + 1, out)?;
                }
            }
        }
    }
    Ok(())
}
fn write_bin(value: &[u8], out: &mut Vec<u8>) {
    let len = value.len();
    if len <= u8::MAX as usize {
        out.extend_from_slice(&[0xc4, len as u8]);
    } else if len <= u16::MAX as usize {
        out.push(0xc5);
        out.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        out.push(0xc6);
        out.extend_from_slice(&(len as u32).to_be_bytes());
    }
    out.extend_from_slice(value)
}
pub(super) fn validate_payload(
    op: &str,
    value: &Value,
    path: &str,
    depth: usize,
) -> Result<(), NamedError> {
    if depth > 64 {
        return Err(shape(path, "request nesting exceeds numeric decoder depth"));
    }
    let root =
        crate::tables::generated::ty("DbRequest").ok_or_else(|| dict("DbRequest table missing"))?;
    let variant = root
        .variants
        .iter()
        .find(|row| row.name == op)
        .ok_or_else(|| shape(path, "unknown request op"))?;
    if variant.shape == "unit" {
        return Ok(());
    }
    let fields = &variant.fields;
    if variant.shape == "newtype" {
        return validate_type(
            fields.first().map(|f| f.ty).unwrap_or(""),
            value,
            path,
            depth + 1,
        );
    }
    validate_struct("DbRequest", fields, value, path, depth + 1)
}

pub(super) fn validate_type(
    ty: &str,
    value: &Value,
    path: &str,
    depth: usize,
) -> Result<(), NamedError> {
    if depth > 64 {
        return Err(shape(path, "request nesting exceeds numeric decoder depth"));
    }
    if let Some(inner) = ty.strip_prefix("Option<").and_then(|s| s.strip_suffix('>')) {
        if value.is_null() {
            return Ok(());
        }
        return validate_type(inner, value, path, depth + 1);
    }
    if let Some(inner) = ty.strip_prefix("Vec<").and_then(|s| s.strip_suffix('>')) {
        let items = value
            .as_array()
            .ok_or_else(|| shape(path, "expected array"))?;
        for (i, item) in items.iter().enumerate() {
            validate_type(inner, item, &format!("{path}[{i}]"), depth + 1)?;
        }
        return Ok(());
    }
    if ty.starts_with("TMap<") {
        let map = value
            .as_object()
            .ok_or_else(|| shape(path, "expected object"))?;
        if map.len() > 1000 {
            return Err(shape(path, "map exceeds 1000-entry cap"));
        }
        return Ok(());
    }
    if matches!(ty, "String" | "str" | "crate::auth::SecretString") {
        if !value.is_string() {
            return Err(shape(path, "expected string"));
        }
        return Ok(());
    }
    if matches!(
        ty,
        "u8" | "u16" | "u32" | "u64" | "usize" | "i8" | "i16" | "i32" | "i64"
    ) {
        if !value.as_number().is_some_and(|n| n.is_i64() || n.is_u64()) {
            return Err(shape(path, "expected integer"));
        }
        return Ok(());
    }
    if ty == "bool" {
        if !value.is_boolean() {
            return Err(shape(path, "expected boolean"));
        }
        return Ok(());
    }
    if value.is_null() {
        return Err(shape(path, "required value cannot be null"));
    }
    let table = crate::tables::generated::ty(ty);
    if let Some(table) = table {
        return match table.kind {
            "struct" => validate_struct(ty, table.fields, value, path, depth + 1),
            "enum" => validate_enum(ty, table.variants, value, path, depth + 1),
            "newtype" => validate_type(
                table.fields.first().map(|f| f.ty).unwrap_or(""),
                value,
                path,
                depth + 1,
            ),
            _ => Ok(()),
        };
    }
    Ok(())
}

fn validate_struct(
    name: &str,
    fields: &[crate::tables::generated::Field],
    value: &Value,
    path: &str,
    depth: usize,
) -> Result<(), NamedError> {
    let object = value
        .as_object()
        .ok_or_else(|| shape(path, "expected object"))?;
    for key in object.keys() {
        if !fields.iter().any(|field| field.name == key) {
            return Err(shape(
                &format!("{path}.{key}"),
                &format!("unexpected member for {name}"),
            ));
        }
    }
    for field in fields {
        if let Some(item) = object.get(field.name) {
            if !item.is_null() {
                validate_type(field.ty, item, &format!("{path}.{}", field.name), depth + 1)?;
            }
        }
    }
    Ok(())
}

fn validate_enum(
    name: &str,
    variants: &[crate::tables::generated::Variant],
    value: &Value,
    path: &str,
    depth: usize,
) -> Result<(), NamedError> {
    let (wire, payload) = if let Some(text) = value.as_str() {
        (text, &Value::Null)
    } else {
        let object = value
            .as_object()
            .ok_or_else(|| shape(path, "expected single-key enum object or unit string"))?;
        if object.len() != 1 {
            return Err(shape(path, "enum must have exactly one variant key"));
        }
        let (wire, payload) = object
            .iter()
            .next()
            .ok_or_else(|| shape(path, "empty enum"))?;
        (wire.as_str(), payload)
    };
    let variant = variants
        .iter()
        .find(|item| item.name == wire)
        .ok_or_else(|| shape(path, &format!("unknown {name} variant {wire:?}")))?;
    match variant.shape {
        "unit" => {
            if !payload.is_null() {
                return Err(shape(path, "unit variant takes no payload"));
            }
        }
        "newtype" => validate_type(
            variant.fields.first().map(|f| f.ty).unwrap_or(""),
            payload,
            path,
            depth + 1,
        )?,
        "struct" => validate_struct(name, variant.fields, payload, path, depth + 1)?,
        _ => {}
    }
    Ok(())
}

pub(super) fn lower_type(
    ty: &str,
    value: &Value,
    path: &str,
    repo: &str,
    names: &Names,
    write: bool,
    depth: usize,
) -> Result<Value, NamedError> {
    if ty == "FieldPath" || ty == "IdPath" {
        return lower_path(value, path, repo, names, write);
    }
    if ty == "TableRef" {
        return lower_table(value, path);
    }
    if ty == "RecordId" {
        return lower_record_id(value, path);
    }
    if ty == "QueryValue" {
        return lower_query_value(value, path, depth + 1);
    }
    if ty == "Filter" {
        return lower_filter(value, path, repo, names, depth + 1);
    }
    if ty == "FilterValue" {
        return lower_filter_value(value, path, repo, names, depth + 1);
    }
    if depth > 64 {
        return Err(shape(path, "numeric request depth exceeded"));
    }
    if let Some(inner) = ty.strip_prefix("Option<").and_then(|s| s.strip_suffix('>')) {
        if value.is_null() {
            return Ok(Value::Null);
        }
        return lower_type(inner, value, path, repo, names, write, depth + 1);
    }
    if ty.starts_with("TMap<") {
        return lower_map(value, path, repo, names, write, depth + 1);
    }
    if let Some(inner) = ty.strip_prefix("Vec<").and_then(|s| s.strip_suffix('>')) {
        let items = value
            .as_array()
            .ok_or_else(|| shape(path, "expected array"))?;
        let mut out = Vec::with_capacity(items.len());
        for (i, item) in items.iter().enumerate() {
            out.push(lower_type(
                inner,
                item,
                &format!("{path}[{i}]"),
                repo,
                names,
                write,
                depth + 1,
            )?);
        }
        return Ok(Value::Array(out));
    }
    if matches!(
        ty,
        "VisibilityWait"
            | "IsolationLevel"
            | "RequestDurability"
            | "IndexVisibility"
            | "OrderDirection"
            | "NullsOrder"
            | "EventMask"
    ) {
        return lower_unit_enum(ty, value, path);
    }
    if let Some(table) = crate::tables::generated::ty(ty) {
        return match table.kind {
            "struct" => lower_struct(ty, table.fields, value, path, repo, names, write, depth + 1),
            "enum" => lower_enum(
                ty,
                table.variants,
                value,
                path,
                repo,
                names,
                write,
                depth + 1,
            ),
            "newtype" => lower_type(
                table.fields.first().map(|f| f.ty).unwrap_or(""),
                value,
                path,
                repo,
                names,
                write,
                depth + 1,
            ),
            _ => Ok(value.clone()),
        };
    }
    if matches!(
        ty,
        "VisibilityWait"
            | "IsolationLevel"
            | "RequestDurability"
            | "IndexVisibility"
            | "OrderDirection"
            | "NullsOrder"
            | "EventMask"
    ) {
        return lower_unit_enum(ty, value, path);
    }
    Ok(value.clone())
}

pub(super) fn lower_unit_enum(ty: &str, value: &Value, path: &str) -> Result<Value, NamedError> {
    let text = value
        .as_str()
        .ok_or_else(|| shape(path, "expected enum variant string"))?;
    let row = crate::tables::generated::variant(ty, text)
        .ok_or_else(|| shape(path, "unknown enum variant"))?;
    if row.shape != "unit" {
        return Err(shape(path, "expected unit enum variant"));
    }
    Ok(Value::from(row.id))
}
fn lower_struct(
    name: &str,
    fields: &[crate::tables::generated::Field],
    value: &Value,
    path: &str,
    repo: &str,
    names: &Names,
    write: bool,
    depth: usize,
) -> Result<Value, NamedError> {
    let object = value
        .as_object()
        .ok_or_else(|| shape(path, "expected object"))?;
    let mut out = serde_json::Map::new();
    for (key, raw) in object {
        let field = fields.iter().find(|f| f.name == key).ok_or_else(|| {
            shape(
                &format!("{path}.{key}"),
                &format!("unexpected member for {name}"),
            )
        })?;
        if raw.is_null() {
            if field.ty.starts_with("Option<") {
                out.insert(field.index.to_string(), Value::Null);
            }
        } else {
            out.insert(
                field.index.to_string(),
                lower_type(
                    field.ty,
                    raw,
                    &format!("{path}.{key}"),
                    repo,
                    names,
                    write,
                    depth + 1,
                )?,
            );
        }
    }
    if name == "BatchRequest" {
        out = lower_batch(value, path, repo, names, depth + 1)?;
    }
    if name == "Select" {
        return lower_select(value, path, repo, names, depth + 1);
    }
    if name == "GroupBy" {
        return lower_group(value, path, repo, names, depth + 1);
    }
    if name == "OrderBy" {
        return lower_order(value, path, repo, names, depth + 1);
    }
    Ok(Value::Object(out))
}
fn lower_select(
    value: &Value,
    path: &str,
    repo: &str,
    names: &Names,
    depth: usize,
) -> Result<Value, NamedError> {
    let obj = value
        .as_object()
        .ok_or_else(|| shape(path, "Select expects object"))?;
    let items = obj
        .get("items")
        .and_then(Value::as_array)
        .ok_or_else(|| shape(path, "Select.items expects array"))?;
    let mut lowered = Vec::new();
    let mut aliases = std::collections::BTreeSet::new();
    for (i, item) in items.iter().enumerate() {
        let entry = item
            .as_object()
            .ok_or_else(|| shape(path, "select item expects object"))?;
        let kind = entry
            .get("type")
            .and_then(Value::as_str)
            .ok_or_else(|| shape(path, "select item requires type"))?;
        let row = crate::tables::generated::variant("SelectItem", kind)
            .ok_or_else(|| shape(path, "unknown select item"))?;
        let mut body = serde_json::Map::new();
        for (k, v) in entry {
            if k == "type" {
                continue;
            }
            let field = row.fields.iter().find(|f| f.name == k).ok_or_else(|| {
                shape(
                    &format!("{path}.items[{i}].{k}"),
                    "unknown select item member",
                )
            })?;
            let val = if k == "path" {
                lower_path(v, &format!("{path}.items[{i}].path"), repo, names, false)?
            } else if k == "field" {
                if let Some(p) = v.as_array() {
                    lower_path(p, &format!("{path}.items[{i}].field"), repo, names, false)?
                } else {
                    v.clone()
                }
            } else if k == "alias" {
                if let Some(label) = v.as_str() {
                    if !aliases.insert(label.to_owned()) {
                        return Err(shape(path, "duplicate select alias"));
                    }
                    Value::from(i as u64)
                } else {
                    Value::from(i as u64)
                }
            } else {
                lower_type(
                    field.ty,
                    v,
                    &format!("{path}.items[{i}].{k}"),
                    repo,
                    names,
                    false,
                    depth + 1,
                )?
            };
            body.insert(field.index.to_string(), val);
        }
        lowered.push(Value::Object(serde_json::Map::from_iter([(
            row.id.to_string(),
            Value::Object(body),
        )])));
    }
    let mut out = serde_json::Map::new();
    out.insert("0".into(), Value::Array(lowered));
    if let Some(distinct) = obj.get("distinct") {
        out.insert("1".into(), distinct.clone());
    }
    Ok(Value::Object(out))
}
fn lower_group(
    value: &Value,
    path: &str,
    repo: &str,
    names: &Names,
    depth: usize,
) -> Result<Value, NamedError> {
    let obj = value
        .as_object()
        .ok_or_else(|| shape(path, "GroupBy expects object"))?;
    let mut out = serde_json::Map::new();
    if let Some(fields) = obj.get("fields").and_then(Value::as_array) {
        out.insert(
            "0".into(),
            Value::Array(
                fields
                    .iter()
                    .enumerate()
                    .map(|(i, f)| lower_path(f, &format!("{path}.fields[{i}]"), repo, names, false))
                    .collect::<Result<Vec<_>, _>>()?,
            ),
        );
    }
    if let Some(having) = obj.get("having") {
        out.insert(
            "1".into(),
            lower_filter(having, &format!("{path}.having"), repo, names, depth + 1)?,
        );
    }
    if let Some(slots) = obj.get("output_slots") {
        out.insert("2".into(), slots.clone());
    }
    Ok(Value::Object(out))
}
fn lower_order(
    value: &Value,
    path: &str,
    repo: &str,
    names: &Names,
    depth: usize,
) -> Result<Value, NamedError> {
    let obj = value
        .as_object()
        .ok_or_else(|| shape(path, "OrderBy expects object"))?;
    let mut out = serde_json::Map::new();
    if let Some(items) = obj.get("items").and_then(Value::as_array) {
        let mut rows = Vec::new();
        for (i, item) in items.iter().enumerate() {
            let row = item
                .as_object()
                .ok_or_else(|| shape(path, "OrderByItem expects object"))?;
            let mut lowered = serde_json::Map::new();
            for (k, v) in row {
                let id = match k.as_str() {
                    "field" => 0,
                    "direction" => 1,
                    "nulls" => 2,
                    _ => return Err(shape(path, "unknown OrderByItem member")),
                };
                let val = if k == "field" {
                    if v.as_object().is_some() {
                        v.clone()
                    } else {
                        lower_path(v, &format!("{path}.items[{i}].field"), repo, names, false)?
                    }
                } else {
                    lower_type(
                        if k == "direction" {
                            "OrderDirection"
                        } else {
                            "NullsOrder"
                        },
                        v,
                        &format!("{path}.items[{i}].{k}"),
                        repo,
                        names,
                        false,
                        depth + 1,
                    )?
                };
                lowered.insert(id.to_string(), val);
            }
            rows.push(Value::Object(lowered));
        }
        out.insert("0".into(), Value::Array(rows));
    }
    Ok(Value::Object(out))
}
fn lower_enum(
    name: &str,
    variants: &[crate::tables::generated::Variant],
    value: &Value,
    path: &str,
    repo: &str,
    names: &Names,
    write: bool,
    depth: usize,
) -> Result<Value, NamedError> {
    let (wire, payload) = if let Some(text) = value.as_str() {
        (text, &Value::Null)
    } else {
        let object = value
            .as_object()
            .ok_or_else(|| shape(path, "expected enum"))?;
        if object.len() != 1 {
            return Err(shape(path, "enum must have one key"));
        }
        let (k, v) = object
            .iter()
            .next()
            .ok_or_else(|| shape(path, "empty enum"))?;
        (k.as_str(), v)
    };
    let row = variants
        .iter()
        .find(|v| v.name == wire)
        .ok_or_else(|| shape(path, &format!("unknown {name} variant {wire:?}")))?;
    if row.shape == "unit" {
        return Ok(Value::from(row.id));
    }
    let mut members = if row.shape == "struct" {
        let obj = payload
            .as_object()
            .ok_or_else(|| shape(path, "expected enum payload object"))?;
        let mut out = serde_json::Map::new();
        for (k, v) in obj {
            let f =
                row.fields.iter().find(|f| f.name == k).ok_or_else(|| {
                    shape(&format!("{path}.{k}"), "unexpected enum payload member")
                })?;
            out.insert(
                f.index.to_string(),
                lower_type(
                    f.ty,
                    v,
                    &format!("{path}.{k}"),
                    repo,
                    names,
                    write,
                    depth + 1,
                )?,
            );
        }
        out
    } else {
        let f = row
            .fields
            .first()
            .ok_or_else(|| dict("enum newtype table missing field"))?;
        serde_json::Map::from_iter([(
            f.index.to_string(),
            lower_type(f.ty, payload, path, repo, names, write, depth + 1)?,
        )])
    };
    if name == "BatchOp" {
        return lower_batch_op(wire, payload, path, repo, names, depth + 1);
    }
    if name == "Filter" {
        return lower_filter(value, path, repo, names, depth + 1);
    }
    if name == "FilterValue" {
        return lower_filter_value(value, path, repo, names, depth + 1);
    }
    if name == "SelectItem" {
        let mut m = serde_json::Map::new();
        m.insert(row.id.to_string(), Value::Object(members));
        return Ok(Value::Object(m));
    }
    Ok(Value::Object(std::mem::take(&mut members)))
}
