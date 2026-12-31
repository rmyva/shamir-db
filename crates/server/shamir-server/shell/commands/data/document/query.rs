//! The query document.

use std::rc::Rc;

use serde::{Deserialize, Deserializer};
use shamir_client::{NameScopes, NamedBuildError};
use shamir_query_builder::dict::FieldResolver;
use shamir_query_builder::query::{PendingSelectItem, Query};
use shamir_query_builder::select;

use super::filter::{FieldPath, Where};

pub(super) fn main_repo() -> String {
    "main".to_owned()
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::shell) struct QueryDoc {
    #[serde(default = "main_repo")]
    pub(super) repo: String,
    pub(super) table: String,
    #[serde(default, rename = "where")]
    filter: Option<Where>,
    #[serde(default)]
    select: Vec<SelectDoc>,
    #[serde(default)]
    distinct: bool,
    #[serde(default)]
    group_by: Vec<FieldPath>,
    #[serde(default)]
    having: Option<Where>,
    #[serde(default)]
    order: Vec<OrderDoc>,
    #[serde(default)]
    limit: Option<u64>,
    #[serde(default)]
    offset: Option<u64>,
    #[serde(default)]
    count_total: bool,
    #[serde(default)]
    with_version: bool,
    #[serde(default)]
    explain: bool,
    #[serde(default)]
    as_of_version: Option<u64>,
    #[serde(default)]
    as_of_timestamp: Option<u64>,
    #[serde(default)]
    history: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum SelectDoc {
    Field(FieldPath),
    Aggregate(Aggregate),
}

#[derive(Debug, Clone, Deserialize)]
#[serde(try_from = "AggregateSpec")]
struct Aggregate {
    function: Function,
    label: Option<String>,
}

#[derive(Debug, Clone)]
enum Function {
    CountAll,
    Count(FieldPath),
    Sum(FieldPath),
    Avg(FieldPath),
    Min(FieldPath),
    Max(FieldPath),
}

/// Absent stays `None`; an explicit `null` is refused instead of silently
/// dropped.
fn present<'de, T, D>(de: D) -> Result<Option<T>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    match Option::<T>::deserialize(de)? {
        Some(value) => Ok(Some(value)),
        None => Err(serde::de::Error::custom(
            "null is not an aggregate argument",
        )),
    }
}

/// A raw `count` argument: the string form keeps `"*"` count-all (checked
/// before the dotted path is normalized), a segment list keeps `*` a literal
/// field name.
#[derive(Deserialize)]
#[serde(untagged)]
enum CountArg {
    Dotted(String),
    Segments(FieldPath),
}

/// `{"count": "*"}`, `{"count": ["price.net"]}` or `{"sum": "price", "as":
/// "total"}`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AggregateSpec {
    #[serde(default, deserialize_with = "present")]
    count: Option<CountArg>,
    #[serde(default, deserialize_with = "present")]
    sum: Option<FieldPath>,
    #[serde(default, deserialize_with = "present")]
    avg: Option<FieldPath>,
    #[serde(default, deserialize_with = "present")]
    min: Option<FieldPath>,
    #[serde(default, deserialize_with = "present")]
    max: Option<FieldPath>,
    #[serde(rename = "as")]
    label: Option<String>,
}

impl TryFrom<AggregateSpec> for Aggregate {
    type Error = String;

    fn try_from(spec: AggregateSpec) -> Result<Self, String> {
        let count = match spec.count {
            Some(CountArg::Dotted(text)) if text == "*" => Some(Function::CountAll),
            Some(CountArg::Dotted(text)) => Some(Function::Count(FieldPath(
                super::filter::field_path(&text)?,
            ))),
            Some(CountArg::Segments(path)) => Some(Function::Count(path)),
            None => None,
        };
        let mut named = [
            count,
            spec.sum.map(Function::Sum),
            spec.avg.map(Function::Avg),
            spec.min.map(Function::Min),
            spec.max.map(Function::Max),
        ]
        .into_iter()
        .flatten();
        match (named.next(), named.next()) {
            (Some(function), None) => Ok(Self {
                function,
                label: spec.label,
            }),
            _ => Err("an aggregate names exactly one of count, sum, avg, min, max".to_owned()),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum OrderDoc {
    Ascending(FieldPath),
    Directed(DirectedOrder),
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct DirectedOrder {
    field: FieldPath,
    #[serde(default)]
    desc: bool,
}

impl QueryDoc {
    /// Whether the document asks for a part of the rows.
    pub(in crate::shell) fn has_page(&self) -> bool {
        self.limit.is_some() || self.offset.is_some()
    }

    pub(in crate::shell) fn build(&self, names: &NameScopes) -> Result<Query, NamedBuildError> {
        let scope = names.repo(&self.repo);
        let mut query =
            Query::with_repo(self.repo.clone(), self.table.clone()).with_scope(Rc::clone(&scope));
        if let Some(filter) = &self.filter {
            query = query.where_(filter.lower(&*scope)?);
        }
        if !self.select.is_empty() {
            let items = self
                .select
                .iter()
                .map(|item| item.lower(&*scope))
                .collect::<Result<Vec<_>, _>>()?;
            query = query.select(items);
        }
        if self.distinct {
            query = query.distinct();
        }
        for path in &self.group_by {
            query = query.group_by(path.0.clone());
        }
        if let Some(filter) = &self.having {
            query = query.having(filter.lower(&*scope)?);
        }
        for order in &self.order {
            query = match order {
                OrderDoc::Ascending(path) => query.order_by_asc(path.0.clone()),
                OrderDoc::Directed(order) if order.desc => {
                    query.order_by_desc(order.field.0.clone())
                }
                OrderDoc::Directed(order) => query.order_by_asc(order.field.0.clone()),
            };
        }
        if let Some(limit) = self.limit {
            query = query.limit(limit);
        }
        if let Some(offset) = self.offset {
            query = query.offset(offset);
        }
        if self.count_total {
            query = query.count_total(true);
        }
        if self.with_version {
            query = query.with_version();
        }
        if self.explain {
            query = query.explain();
        }
        if let Some(version) = self.as_of_version {
            query = query.as_of_version(version);
        }
        if let Some(timestamp) = self.as_of_timestamp {
            query = query.as_of_timestamp(timestamp);
        }
        if self.history {
            query = query.history();
        }
        Ok(query)
    }
}

impl SelectDoc {
    fn lower(&self, scope: &dyn FieldResolver) -> Result<PendingSelectItem, NamedBuildError> {
        let aggregate = match self {
            Self::Field(path) => {
                return Ok(PendingSelectItem::Text {
                    path: path.0.clone(),
                    label: path.0.join("."),
                })
            }
            Self::Aggregate(aggregate) => aggregate,
        };
        let item = match &aggregate.function {
            Function::CountAll => select::count_all(0),
            Function::Count(path) => select::count(scope, path.0.clone(), 0)?,
            Function::Sum(path) => select::sum(scope, path.0.clone(), 0)?,
            Function::Avg(path) => select::avg(scope, path.0.clone(), 0)?,
            Function::Min(path) => select::min(scope, path.0.clone(), 0)?,
            Function::Max(path) => select::max(scope, path.0.clone(), 0)?,
        };
        Ok(match &aggregate.label {
            Some(label) => select::named(label.clone(), item),
            None => select::unnamed(item),
        })
    }
}
