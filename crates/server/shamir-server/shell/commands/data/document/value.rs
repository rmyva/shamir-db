//! Literal values of a document: JSON scalars, lists and, in records and
//! `one_of` members, objects.
//! `{"$hex": "..."}` is a binary value.

use serde::Deserialize;
use serde_json::{Map, Number, Value};
use shamir_query_types::filter::FilterValue;
use shamir_types::types::value::QueryValue;

/// Nesting bound of one literal.
const MAX_DEPTH: usize = 32;

/// The one key of a binary value.
const HEX_KEY: &str = "$hex";

/// A value compared by a filter or passed to a function.
#[derive(Debug, Clone, Deserialize)]
#[serde(try_from = "Value")]
pub(in crate::shell) struct Literal(pub(in crate::shell) FilterValue);

impl TryFrom<Value> for Literal {
    type Error = String;

    fn try_from(value: Value) -> Result<Self, String> {
        filter_value(value, 0).map(Literal)
    }
}

/// A literal with objects, whose keys are field names (a `one_of` member).
#[derive(Debug, Clone, Deserialize)]
#[serde(try_from = "Value")]
pub(in crate::shell) struct Tree(pub(in crate::shell) QueryValue);

impl TryFrom<Value> for Tree {
    type Error = String;

    fn try_from(value: Value) -> Result<Self, String> {
        query_value(value, 0).map(Tree)
    }
}

/// A record written to a table: field name and value.
#[derive(Debug, Clone, Deserialize)]
#[serde(try_from = "Map<String, Value>")]
pub(in crate::shell) struct Record(pub(in crate::shell) Vec<(String, QueryValue)>);

impl TryFrom<Map<String, Value>> for Record {
    type Error = String;

    fn try_from(fields: Map<String, Value>) -> Result<Self, String> {
        fields
            .into_iter()
            .map(|(key, value)| query_value(value, 1).map(|value| (key, value)))
            .collect::<Result<Vec<_>, String>>()
            .map(Record)
    }
}

fn filter_value(value: Value, depth: usize) -> Result<FilterValue, String> {
    check_depth(depth)?;
    Ok(match value {
        Value::Null => FilterValue::Null,
        Value::Bool(flag) => FilterValue::Bool(flag),
        Value::Number(number) => match number.as_i64() {
            Some(int) => FilterValue::Int(int),
            None => FilterValue::Float(float(&number)?),
        },
        Value::String(text) => FilterValue::String(text),
        Value::Array(items) => FilterValue::Array(
            items
                .into_iter()
                .map(|item| filter_value(item, depth + 1))
                .collect::<Result<Vec<_>, _>>()?,
        ),
        Value::Object(fields) => FilterValue::Binary(
            binary(&fields)?.ok_or("an object is not a value here; only {\"$hex\": ..} is")?,
        ),
    })
}

fn query_value(value: Value, depth: usize) -> Result<QueryValue, String> {
    check_depth(depth)?;
    Ok(match value {
        Value::Null => QueryValue::Null,
        Value::Bool(flag) => QueryValue::Bool(flag),
        Value::Number(number) => match (number.as_i64(), number.as_u64()) {
            (Some(int), _) => QueryValue::Int(int),
            (None, Some(big)) => QueryValue::from(big),
            (None, None) => QueryValue::F64(float(&number)?),
        },
        Value::String(text) => QueryValue::Str(text),
        Value::Array(items) => QueryValue::List(
            items
                .into_iter()
                .map(|item| query_value(item, depth + 1))
                .collect::<Result<Vec<_>, _>>()?,
        ),
        Value::Object(fields) => match binary(&fields)? {
            Some(bytes) => QueryValue::Bin(bytes),
            None => {
                let mut map = shamir_collections::new_map();
                for (key, item) in fields {
                    map.insert(key, query_value(item, depth + 1)?);
                }
                QueryValue::Map(map)
            }
        },
    })
}

fn check_depth(depth: usize) -> Result<(), String> {
    if depth > MAX_DEPTH {
        return Err(format!("a value is nested deeper than {MAX_DEPTH}"));
    }
    Ok(())
}

fn float(number: &Number) -> Result<f64, String> {
    if number.is_u64() {
        return Err(format!("{number} is out of the 64-bit signed range"));
    }
    number
        .as_f64()
        .ok_or_else(|| format!("{number} is not a supported number"))
}

/// The bytes of `{"$hex": ".."}`; `None` for any other object.
fn binary(fields: &Map<String, Value>) -> Result<Option<Vec<u8>>, String> {
    match (fields.len(), fields.get(HEX_KEY)) {
        (1, Some(Value::String(text))) => hex::decode(text)
            .map(Some)
            .map_err(|_| "$hex needs an even number of hex digits".to_owned()),
        _ => Ok(None),
    }
}
