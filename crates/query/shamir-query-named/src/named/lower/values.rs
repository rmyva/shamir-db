//! Field paths, filters, values, and value-level wire tags.

pub(crate) use super::super::lower::shape;
use crate::named::model::Names;
use crate::{NamedError, NamedErrorKind};
use serde_json::Value;

fn lower_map(
    value: &Value,
    path: &str,
    repo: &str,
    names: &Names,
    write: bool,
    depth: usize,
) -> Result<Value, NamedError> {
    let obj = value
        .as_object()
        .ok_or_else(|| shape(path, "expected map"))?;
    let mut out = serde_json::Map::new();
    for (k, v) in obj {
        let id = names.field(repo, k).ok_or_else(|| {
            dict_at(
                &format!("{path}.{k}"),
                &format!("field {k:?} is not present in repo {repo:?}"),
            )
        })?;
        out.insert(
            id.to_string(),
            lower_query_value(v, &format!("{path}.{k}"), depth + 1)?,
        );
    }
    Ok(Value::Object(out))
}
pub(super) fn lower_path(
    value: &Value,
    path: &str,
    repo: &str,
    names: &Names,
    write: bool,
) -> Result<Value, NamedError> {
    let parts = value
        .as_array()
        .ok_or_else(|| shape(path, "field path must be a nonempty array of names"))?;
    if parts.is_empty() {
        return Err(shape(path, "field path cannot be empty"));
    }
    let mut ids = Vec::new();
    for (i, part) in parts.iter().enumerate() {
        let name = part.as_str().ok_or_else(|| {
            shape(
                &format!("{path}[{i}]"),
                "field path segment must be a string",
            )
        })?;
        let id = names.field(repo, name).ok_or_else(|| {
            dict_at(
                &format!("{path}[{i}]"),
                &format!("field {name:?} is not present in repo {repo:?}"),
            )
        })?;
        ids.push(Value::from(id));
    }
    Ok(Value::Array(ids))
}
pub(super) fn lower_table(value: &Value, path: &str) -> Result<Value, NamedError> {
    let (repo, table) = if let Some(s) = value.as_str() {
        ("main", s)
    } else if let Some(a) = value.as_array() {
        if a.len() != 2 {
            return Err(shape(path, "table ref pair must have length two"));
        }
        (
            a[0].as_str()
                .ok_or_else(|| shape(path, "repo must be string"))?,
            a[1].as_str()
                .ok_or_else(|| shape(path, "table must be string"))?,
        )
    } else if let Some(o) = value.as_object() {
        (
            o.get("repo")
                .and_then(Value::as_str)
                .ok_or_else(|| shape(path, "repo must be string"))?,
            o.get("table")
                .and_then(Value::as_str)
                .ok_or_else(|| shape(path, "table must be string"))?,
        )
    } else {
        return Err(shape(path, "invalid table reference"));
    };
    Ok(Value::Object(serde_json::Map::from_iter([
        (0.to_string(), Value::String(repo.to_owned())),
        (1.to_string(), Value::String(table.to_owned())),
    ])))
}
fn lower_record_id(value: &Value, path: &str) -> Result<Value, NamedError> {
    let text = value
        .as_str()
        .ok_or_else(|| shape(path, "record id must be text"))?;
    if text.len() > 22 {
        return Err(shape(path, "record id text exceeds 22 bytes"));
    }
    Ok(Value::String(text.to_owned()))
}
pub(super) fn lower_query_value(
    value: &Value,
    path: &str,
    depth: usize,
) -> Result<Value, NamedError> {
    if depth > 64 {
        return Err(shape(path, "value nesting exceeds 64"));
    }
    if let Some(obj) = value.as_object() {
        if obj.len() == 1 {
            let (k, v) = obj
                .iter()
                .next()
                .ok_or_else(|| shape(path, "empty tagged value"))?;
            if k == "$i64" {
                let n = parse_signed(v, path)?;
                let mut m = serde_json::Map::new();
                m.insert("2".into(), Value::from(n));
                return Ok(Value::Object(m));
            }
            if k == "$u64" {
                let n = parse_unsigned(v, path)?;
                let mut m = serde_json::Map::new();
                m.insert("2".into(), Value::from(n));
                return Ok(Value::Object(m));
            }
            if k == "$big" {
                let s = v
                    .as_str()
                    .ok_or_else(|| shape(path, "$big requires exact decimal string"))?;
                return Ok(Value::Object(serde_json::Map::from_iter([(
                    "5".into(),
                    Value::String(s.to_owned()),
                )])));
            }
            if k == "$dec" {
                let s = v
                    .as_str()
                    .ok_or_else(|| shape(path, "$dec requires exact decimal string"))?;
                return Ok(Value::Object(serde_json::Map::from_iter([(
                    "4".into(),
                    Value::String(s.to_owned()),
                )])));
            }
            if k == "$f64" {
                let s = v
                    .as_str()
                    .ok_or_else(|| shape(path, "$f64 requires string"))?;
                if s != "NaN"
                    && s != "Infinity"
                    && s != "-Infinity"
                    && s != "-0"
                    && !s.parse::<f64>().is_ok_and(|n| n.is_finite())
                {
                    return Err(shape(path, "invalid $f64 exact text"));
                }
                return Ok(Value::Object(serde_json::Map::from_iter([(
                    "3".into(),
                    Value::String(s.to_owned()),
                )])));
            }
            if k == "$bin" {
                let s = v
                    .as_str()
                    .ok_or_else(|| shape(path, "$bin requires unpadded base64url"))?;
                let raw = decode_base64url(s, path)?;
                return Ok(Value::Object(serde_json::Map::from_iter([(
                    "7".into(),
                    raw,
                )])));
            }
            if k == "$set" {
                let arr = v
                    .as_array()
                    .ok_or_else(|| shape(path, "$set requires array"))?;
                let mut m = serde_json::Map::new();
                m.insert(
                    "9".into(),
                    Value::Array(
                        arr.iter()
                            .enumerate()
                            .map(|(i, x)| {
                                lower_query_value(x, &format!("{path}.$set[{i}]"), depth + 1)
                            })
                            .collect::<Result<Vec<_>, _>>()?,
                    ),
                );
                return Ok(Value::Object(m));
            }
            if k == "$map" {
                let map = v
                    .as_object()
                    .ok_or_else(|| shape(path, "$map requires object"))?;
                let lowered = map
                    .iter()
                    .map(|(key, val)| {
                        Ok((
                            key.clone(),
                            lower_query_value(val, &format!("{path}.$map.{key}"), depth + 1)?,
                        ))
                    })
                    .collect::<Result<serde_json::Map<_, _>, NamedError>>()?;
                return Ok(Value::Object(serde_json::Map::from_iter([(
                    "10".into(),
                    Value::Object(lowered),
                )])));
            }
        }
        let mut map = serde_json::Map::new();
        for (k, v) in obj {
            map.insert(
                k.clone(),
                lower_query_value(v, &format!("{path}.{k}"), depth + 1)?,
            );
        }
        let mut wrapper = serde_json::Map::new();
        wrapper.insert("10".into(), Value::Object(map));
        return Ok(Value::Object(wrapper));
    }
    if let Some(arr) = value.as_array() {
        return Ok(Value::Array(
            arr.iter()
                .enumerate()
                .map(|(i, v)| lower_query_value(v, &format!("{path}[{i}]"), depth + 1))
                .collect::<Result<Vec<_>, _>>()?,
        ));
    }
    if let Some(n) = value.as_number() {
        if n.is_i64()
            && n.as_i64()
                .is_some_and(|x| x.unsigned_abs() > ((1u64 << 53) - 1))
        {
            return Err(shape(
                path,
                "integer beyond ±(2^53−1) must use a tagged decimal string",
            ));
        }
        if n.is_u64() && n.as_u64().is_some_and(|x| x > ((1u64 << 53) - 1)) {
            return Err(shape(
                path,
                "integer beyond ±(2^53−1) must use a tagged decimal string",
            ));
        }
    }
    Ok(value.clone())
}
pub(super) fn lower_filter(
    value: &Value,
    path: &str,
    repo: &str,
    names: &Names,
    depth: usize,
) -> Result<Value, NamedError> {
    let obj = value
        .as_object()
        .ok_or_else(|| shape(path, "Filter requires object"))?;
    let op = obj
        .get("op")
        .and_then(Value::as_str)
        .ok_or_else(|| shape(path, "Filter requires string op"))?;
    let row = crate::tables::generated::variant("Filter", op)
        .ok_or_else(|| shape(path, "unknown Filter op"))?;
    let mut m = serde_json::Map::new();
    for (k, v) in obj {
        if k == "op" {
            continue;
        }
        let field = row
            .fields
            .iter()
            .find(|f| f.name == k)
            .ok_or_else(|| shape(&format!("{path}.{k}"), "undeclared Filter member"))?;
        let lowered = if field.ty == "FieldPath" {
            lower_path(v, &format!("{path}.{k}"), repo, names, false)?
        } else if field.ty == "FilterValue" {
            lower_filter_value(v, &format!("{path}.{k}"), repo, names, depth + 1)?
        } else if field.ty == "Vec<FilterValue>" {
            let a = v.as_array().ok_or_else(|| shape(path, "expected array"))?;
            Value::Array(
                a.iter()
                    .enumerate()
                    .map(|(i, x)| {
                        lower_filter_value(x, &format!("{path}.{k}[{i}]"), repo, names, depth + 1)
                    })
                    .collect::<Result<Vec<_>, _>>()?,
            )
        } else if field.ty == "Vec<Filter>" {
            let a = v.as_array().ok_or_else(|| shape(path, "expected array"))?;
            Value::Array(
                a.iter()
                    .enumerate()
                    .map(|(i, x)| {
                        lower_filter(x, &format!("{path}.{k}[{i}]"), repo, names, depth + 1)
                    })
                    .collect::<Result<Vec<_>, _>>()?,
            )
        } else {
            lower_type(
                field.ty,
                v,
                &format!("{path}.{k}"),
                repo,
                names,
                false,
                depth + 1,
            )?
        };
        m.insert(field.index.to_string(), lowered);
    }
    Ok(Value::Object(serde_json::Map::from_iter([(
        row.id.to_string(),
        Value::Object(m),
    )])))
}
pub(super) fn lower_filter_value(
    value: &Value,
    path: &str,
    repo: &str,
    names: &Names,
    depth: usize,
) -> Result<Value, NamedError> {
    if value.is_null() {
        return Ok(Value::from(0));
    }
    if let Some(obj) = value.as_object() {
        let sentinels = [
            "$ref", "$query", "$fn", "$expr", "$cond", "$param", "$event",
        ];
        let found: Vec<_> = obj
            .keys()
            .filter(|k| sentinels.contains(&k.as_str()))
            .collect();
        if found.len() != 1 {
            return Err(shape(
                path,
                "FilterValue object must carry exactly one supported $ sentinel",
            ));
        }
        let key = found[0].as_str();
        let (id, payload) = match key {
            "$ref" => (7, lower_path(&obj[key], path, repo, names, false)?),
            "$query" => {
                let mut m = serde_json::Map::new();
                m.insert("0".into(), Value::from(0));
                m.insert("1".into(), Value::Array(Vec::new()));
                (8, Value::Object(m))
            }
            "$fn" => (
                9,
                lower_type("FnCall", &obj[key], path, repo, names, false, depth + 1)?,
            ),
            "$expr" => (
                10,
                lower_type("FilterExpr", &obj[key], path, repo, names, false, depth + 1)?,
            ),
            "$cond" => (
                11,
                lower_type("Cond", &obj[key], path, repo, names, false, depth + 1)?,
            ),
            "$param" => (
                12,
                Value::Object(serde_json::Map::from_iter([(
                    0.to_string(),
                    Value::from(0),
                )])),
            ),
            "$event" => (
                16,
                Value::Object(serde_json::Map::from_iter([(
                    0.to_string(),
                    Value::from(match obj[key].as_str().unwrap_or("") {
                        "table" => 0,
                        "op" => 1,
                        "key" => 2,
                        "commit_version" => 3,
                        _ => return Err(shape(path, "unknown event member")),
                    }),
                )])),
            ),
            _ => return Err(shape(path, "unsupported sentinel")),
        };
        return Ok(Value::Object(serde_json::Map::from_iter([(
            id.to_string(),
            payload,
        )])));
    }
    if let Some(arr) = value.as_array() {
        return Ok(Value::Object(serde_json::Map::from_iter([(
            6.to_string(),
            Value::Array(
                arr.iter()
                    .enumerate()
                    .map(|(i, x)| {
                        lower_filter_value(x, &format!("{path}[{i}]"), repo, names, depth + 1)
                    })
                    .collect::<Result<Vec<_>, _>>()?,
            ),
        )])));
    }
    if let Some(s) = value.as_str() {
        return Ok(Value::Object(serde_json::Map::from_iter([(
            5.to_string(),
            Value::String(s.to_owned()),
        )])));
    }
    if let Some(b) = value.as_bool() {
        return Ok(Value::Object(serde_json::Map::from_iter([(
            1.to_string(),
            Value::Bool(b),
        )])));
    }
    if let Some(n) = value.as_i64() {
        return Ok(Value::Object(serde_json::Map::from_iter([(
            2.to_string(),
            Value::from(n),
        )])));
    }
    if let Some(n) = value.as_f64() {
        return Ok(Value::Object(serde_json::Map::from_iter([(
            3.to_string(),
            Value::from(n),
        )])));
    }
    Err(shape(path, "unsupported FilterValue"))
}
pub(super) fn lower_alias_array(value: &Value, path: &str) -> Result<Value, NamedError> {
    let arr = value
        .as_array()
        .ok_or_else(|| shape(path, "expected alias array"))?;
    Ok(Value::Array(
        arr.iter()
            .enumerate()
            .map(|(i, v)| {
                let s = v
                    .as_str()
                    .ok_or_else(|| shape(&format!("{path}[{i}]"), "alias must be string"))?;
                if s.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(shape(&format!("{path}[{i}]"), "decimal aliases forbidden"));
                }
                Ok(Value::from(i as u64))
            })
            .collect::<Result<Vec<_>, _>>()?,
    ))
}
pub(super) fn lower_scopes(value: &Value, path: &str, names: &Names) -> Result<Value, NamedError> {
    let arr = value
        .as_array()
        .ok_or_else(|| shape(path, "scopes must be array"))?;
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    for (i, item) in arr.iter().enumerate() {
        let pair = item
            .as_array()
            .ok_or_else(|| shape(&format!("{path}[{i}]"), "scope must be pair"))?;
        if pair.len() != 2 {
            return Err(shape(path, "scope must be pair"));
        }
        let repo = pair[0]
            .as_str()
            .ok_or_else(|| shape(path, "scope repo must be text"))?;
        if !seen.insert(repo) {
            return Err(shape(path, "duplicate repo scope"));
        }
        let inc = if let Some(scope) = names.repos.get(repo) {
            scope
                .incarnation
                .ok_or_else(|| dict_at(path, "repo incarnation missing"))?
        } else {
            return Err(dict_at(path, "scope repo dictionary missing"));
        };
        let given = pair[1]
            .as_array()
            .ok_or_else(|| shape(path, "incarnation must be 16-byte array"))?;
        if given.len() != 16 {
            return Err(shape(path, "incarnation must contain 16 bytes"));
        }
        if given
            .iter()
            .enumerate()
            .any(|(i, b)| b.as_u64() != Some(u64::from(inc[i])))
        {
            return Err(dict_at(path, "scope incarnation mismatch"));
        }
        out.push(Value::Array(vec![
            Value::String(repo.to_owned()),
            Value::Array(inc.iter().map(|b| Value::from(*b)).collect()),
        ]));
    }
    Ok(Value::Array(out))
}
pub(super) fn repo_from(value: &Value) -> Option<&str> {
    if let Some(s) = value.as_str() {
        let _ = s;
        Some("main")
    } else if let Some(a) = value.as_array() {
        a.first()?.as_str()
    } else {
        value.get("repo")?.as_str()
    }
}
pub(super) fn default_limits() -> Value {
    Value::Object(serde_json::Map::from_iter([
        (0.to_string(), Value::from(50)),
        (1.to_string(), Value::from(10)),
        (2.to_string(), Value::from(30)),
        (3.to_string(), Value::from(1_048_576)),
        (4.to_string(), Value::from(4)),
        (5.to_string(), Value::from(1000)),
        (6.to_string(), Value::from(10000)),
        (7.to_string(), Value::from(100000)),
        (8.to_string(), Value::from(1000000)),
        (9.to_string(), Value::from(1000)),
    ]))
}
fn parse_signed(value: &Value, path: &str) -> Result<i64, NamedError> {
    let s = value
        .as_str()
        .ok_or_else(|| shape(path, "tag requires exact integer string"))?;
    s.parse()
        .map_err(|_| shape(path, "integer string is out of i64 range or malformed"))
}
fn parse_unsigned(value: &Value, path: &str) -> Result<u64, NamedError> {
    let s = value
        .as_str()
        .ok_or_else(|| shape(path, "tag requires exact integer string"))?;
    s.parse()
        .map_err(|_| shape(path, "integer string is out of u64 range or malformed"))
}
fn decode_base64url(value: &str, path: &str) -> Result<Value, NamedError> {
    if value.contains('=')
        || value
            .bytes()
            .any(|b| !(b.is_ascii_alphanumeric() || b == b'-' || b == b'_'))
    {
        return Err(shape(path, "$bin must be unpadded base64url"));
    }
    let mut out = Vec::new();
    let mut acc = 0u32;
    let mut bits = 0u8;
    for b in value.bytes() {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'-' => 62,
            b'_' => 63,
            _ => return Err(shape(path, "invalid base64url")),
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 255) as u8);
        }
    }
    if bits >= 6 || ((acc & ((1u32 << bits) - 1)) != 0) {
        return Err(shape(path, "non-canonical base64url"));
    }
    Ok(Value::Array(out.into_iter().map(Value::from).collect()))
}
pub(super) fn shape(path: &str, message: &str) -> NamedError {
    NamedError::at(NamedErrorKind::Shape, path, message)
}
pub(super) fn dict(message: &str) -> NamedError {
    NamedError::at(NamedErrorKind::Dictionary, "$", message)
}
pub(super) fn dict_at(path: &str, message: &str) -> NamedError {
    NamedError::at(NamedErrorKind::Dictionary, path, message)
}
