//! Wire-only externally tagged representation of the supported Filter spike.

use serde::{Deserialize, Serialize};

use crate::read::filter::{FieldPath, Filter, FilterValue};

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
    pub(crate) fn from_filter(value: &Filter) -> Result<Self, FilterWireError> {
        match value {
            Filter::Eq { field, value } => Ok(Self::Eq(EqPayload {
                field: field.clone(),
                value: value.clone(),
            })),
            Filter::Like { field, pattern } => Ok(Self::Like(LikePayload {
                field: field.clone(),
                pattern: pattern.clone(),
            })),
            Filter::IsNull { field } => Ok(Self::IsNull(FieldPayload {
                field: field.clone(),
            })),
            Filter::And { filters } => Ok(Self::And(FiltersPayload {
                filters: filters.clone(),
            })),
            Filter::Or { filters } => Ok(Self::Or(FiltersPayload {
                filters: filters.clone(),
            })),
            Filter::Not { filter } => Ok(Self::Not(NotPayload {
                filter: filter.clone(),
            })),
            _ => Err(FilterWireError::NotConvertedInSpike),
        }
    }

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
