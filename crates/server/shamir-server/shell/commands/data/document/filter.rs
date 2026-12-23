//! The filter form: `{"eq": ["age", 30]}`, `{"and": [F, F]}`, `{"not": F}`.

use serde::Deserialize;
use serde_json::Value;
use shamir_query_builder::dict::{DictError, FieldResolver};
use shamir_query_builder::filter;
use shamir_query_types::filter::Filter;

use super::value::Literal;

/// A field path written as `"a.b"` or `["a", "b"]`.
pub(in crate::shell) fn field_path(text: &str) -> Result<Vec<String>, String> {
    checked(text.split('.').map(str::to_owned).collect())
}

fn checked(segments: Vec<String>) -> Result<Vec<String>, String> {
    if segments.is_empty() || segments.iter().any(String::is_empty) {
        return Err("a field path needs non-empty segments".to_owned());
    }
    Ok(segments)
}

#[derive(Debug, Clone, Deserialize)]
#[serde(try_from = "FieldSpec")]
pub(in crate::shell) struct FieldPath(pub(in crate::shell) Vec<String>);

#[derive(Deserialize)]
#[serde(untagged)]
enum FieldSpec {
    Dotted(String),
    Segments(Vec<String>),
}

impl TryFrom<FieldSpec> for FieldPath {
    type Error = String;

    fn try_from(spec: FieldSpec) -> Result<Self, String> {
        match spec {
            FieldSpec::Dotted(text) => field_path(&text),
            FieldSpec::Segments(segments) => checked(segments),
        }
        .map(FieldPath)
    }
}

/// A filter and its source text (the loss statement quotes it).
#[derive(Debug, Clone, Deserialize)]
#[serde(try_from = "Value")]
pub(in crate::shell) struct Where {
    text: String,
    doc: Box<FilterDoc>,
}

impl TryFrom<Value> for Where {
    type Error = String;

    fn try_from(value: Value) -> Result<Self, String> {
        let text = value.to_string();
        let doc = serde_json::from_value(value).map_err(|error| format!("filter: {error}"))?;
        Ok(Self {
            text,
            doc: Box::new(doc),
        })
    }
}

impl Where {
    pub(in crate::shell) fn text(&self) -> &str {
        &self.text
    }

    pub(in crate::shell) fn lower(&self, scope: &dyn FieldResolver) -> Result<Filter, DictError> {
        self.doc.lower(scope)
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "snake_case")]
enum FilterDoc {
    Eq(FieldPath, Literal),
    Ne(FieldPath, Literal),
    Gt(FieldPath, Literal),
    Gte(FieldPath, Literal),
    Lt(FieldPath, Literal),
    Lte(FieldPath, Literal),
    In(FieldPath, Vec<Literal>),
    NotIn(FieldPath, Vec<Literal>),
    Like(FieldPath, String),
    Ilike(FieldPath, String),
    Regex(FieldPath, String),
    IsNull(FieldPath),
    IsNotNull(FieldPath),
    Exists(FieldPath),
    NotExists(FieldPath),
    Contains(FieldPath, Literal),
    ContainsAny(FieldPath, Vec<Literal>),
    ContainsAll(FieldPath, Vec<Literal>),
    Between(FieldPath, Literal, Literal),
    /// Field, query text, mode.
    Fts(FieldPath, String, String),
    /// Field, query vector, k.
    Vector(FieldPath, Vec<f32>, u32),
    And(Vec<FilterDoc>),
    Or(Vec<FilterDoc>),
    Not(Box<FilterDoc>),
}

impl FilterDoc {
    fn lower(&self, scope: &dyn FieldResolver) -> Result<Filter, DictError> {
        let many = |items: &[Literal]| items.iter().map(|item| item.0.clone()).collect::<Vec<_>>();
        let all = |items: &[FilterDoc]| {
            items
                .iter()
                .map(|item| item.lower(scope))
                .collect::<Result<Vec<_>, _>>()
        };
        match self {
            Self::Eq(f, v) => filter::eq(scope, f.0.clone(), v.0.clone()),
            Self::Ne(f, v) => filter::ne(scope, f.0.clone(), v.0.clone()),
            Self::Gt(f, v) => filter::gt(scope, f.0.clone(), v.0.clone()),
            Self::Gte(f, v) => filter::gte(scope, f.0.clone(), v.0.clone()),
            Self::Lt(f, v) => filter::lt(scope, f.0.clone(), v.0.clone()),
            Self::Lte(f, v) => filter::lte(scope, f.0.clone(), v.0.clone()),
            Self::In(f, v) => filter::in_(scope, f.0.clone(), many(v)),
            Self::NotIn(f, v) => filter::not_in(scope, f.0.clone(), many(v)),
            Self::Like(f, p) => filter::like(scope, f.0.clone(), p.clone()),
            Self::Ilike(f, p) => filter::ilike(scope, f.0.clone(), p.clone()),
            Self::Regex(f, p) => filter::regex(scope, f.0.clone(), p.clone()),
            Self::IsNull(f) => filter::is_null(scope, f.0.clone()),
            Self::IsNotNull(f) => filter::is_not_null(scope, f.0.clone()),
            Self::Exists(f) => filter::exists(scope, f.0.clone()),
            Self::NotExists(f) => filter::not_exists(scope, f.0.clone()),
            Self::Contains(f, v) => filter::contains(scope, f.0.clone(), v.0.clone()),
            Self::ContainsAny(f, v) => filter::contains_any(scope, f.0.clone(), many(v)),
            Self::ContainsAll(f, v) => filter::contains_all(scope, f.0.clone(), many(v)),
            Self::Between(f, from, to) => {
                filter::between(scope, f.0.clone(), from.0.clone(), to.0.clone())
            }
            Self::Fts(f, query, mode) => {
                filter::fts(scope, f.0.clone(), query.clone(), mode.clone())
            }
            Self::Vector(f, vector, k) => {
                filter::vector_similarity(scope, f.0.clone(), vector.clone(), *k)
            }
            Self::And(items) => Ok(filter::and(all(items)?)),
            Self::Or(items) => Ok(filter::or(all(items)?)),
            Self::Not(item) => Ok(filter::not(item.lower(scope)?)),
        }
    }
}
