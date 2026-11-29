//! Wire-only externally tagged representation of the supported Filter spike.

use rmpv::Value;
use serde::{Deserialize, Serialize};

use crate::read::filter::{FieldPath, Filter, FilterValue};

fn integer(value: u64) -> Value {
    Value::from(value)
}

fn indexed_fields(fields: Vec<Value>) -> Value {
    Value::Map(
        fields
            .into_iter()
            .enumerate()
            .map(|(index, value)| (integer(index as u64), value))
            .collect(),
    )
}

fn field_value(field: &FieldPath) -> Value {
    Value::Array(field.iter().cloned().map(Value::from).collect())
}

fn filter_value(value: &FilterValue) -> Result<Value, FilterWireError> {
    rmpv::ext::to_value(value).map_err(|_| FilterWireError::NotConvertedInSpike)
}

/// Build the wire tree without recursively instantiating the `IndexedKeys`
/// serializer adapter. The resulting dynamic MessagePack value is serialized
/// once by the received serializer at the Filter entry point.
pub(crate) fn wire_value(filter: &Filter) -> Result<Value, FilterWireError> {
    let (variant, payload) = match filter {
        Filter::Eq { field, value } => (
            0,
            indexed_fields(vec![field_value(field), filter_value(value)?]),
        ),
        Filter::Like { field, pattern } => (
            6,
            indexed_fields(vec![field_value(field), Value::from(pattern.clone())]),
        ),
        Filter::IsNull { field } => (9, indexed_fields(vec![field_value(field)])),
        Filter::And { filters } => (
            19,
            indexed_fields(vec![Value::Array(
                filters.iter().map(wire_value).collect::<Result<_, _>>()?,
            )]),
        ),
        Filter::Or { filters } => (
            20,
            indexed_fields(vec![Value::Array(
                filters.iter().map(wire_value).collect::<Result<_, _>>()?,
            )]),
        ),
        Filter::Not { filter } => (21, indexed_fields(vec![wire_value(filter)?])),
        _ => return Err(FilterWireError::NotConvertedInSpike),
    };
    Ok(Value::Map(vec![(integer(variant), payload)]))
}

fn de_field_path<'de, D>(deserializer: D) -> Result<FieldPath, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum StringOrSeq {
        One(String),
        Many(Vec<String>),
    }
    Ok(match StringOrSeq::deserialize(deserializer)? {
        StringOrSeq::One(value) => vec![value],
        StringOrSeq::Many(value) => value,
    })
}

#[derive(Serialize, Deserialize)]
pub(crate) struct EqPayload {
    #[serde(deserialize_with = "de_field_path")]
    pub field: FieldPath,
    pub value: FilterValue,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct LikePayload {
    #[serde(deserialize_with = "de_field_path")]
    pub field: FieldPath,
    pub pattern: String,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct FieldPayload {
    #[serde(deserialize_with = "de_field_path")]
    pub field: FieldPath,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct FiltersPayload {
    pub filters: Vec<Filter>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct NotPayload {
    pub filter: Box<Filter>,
}

#[derive(Serialize, Deserialize)]
pub(crate) enum WireFilter {
    Eq(EqPayload),
    Ne,
    Gt,
    Gte,
    Lt,
    Lte,
    Like(LikePayload),
    ILike,
    Regex,
    IsNull(FieldPayload),
    IsNotNull,
    In,
    NotIn,
    Contains,
    ContainsAny,
    ContainsAll,
    Between,
    Exists,
    NotExists,
    And(FiltersPayload),
    Or(FiltersPayload),
    Not(NotPayload),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FilterWireError {
    NotConvertedInSpike,
}

impl WireFilter {
    pub(crate) fn into_filter(self) -> Result<Filter, FilterWireError> {
        match self {
            Self::Eq(p) => Ok(Filter::Eq {
                field: p.field,
                value: p.value,
            }),
            Self::Like(p) => Ok(Filter::Like {
                field: p.field,
                pattern: p.pattern,
            }),
            Self::IsNull(p) => Ok(Filter::IsNull { field: p.field }),
            Self::And(p) => Ok(Filter::And { filters: p.filters }),
            Self::Or(p) => Ok(Filter::Or { filters: p.filters }),
            Self::Not(p) => Ok(Filter::Not { filter: p.filter }),
            _ => Err(FilterWireError::NotConvertedInSpike),
        }
    }
}
