//! Values handed to another scope (`bind`, call parameters): no row is read,
//! and one that cannot be resolved is an error.

use std::fmt;
use std::sync::Arc;

use shamir_funclib::scalar_resolver::ScalarResolver;
use shamir_query_types::read::{NavStep, OpSlot};
use shamir_types::core::interner::Interner;
use shamir_types::types::common::TMap;
use shamir_types::types::value::{InnerValue, QueryValue};

use crate::query::batch::BatchError;
use crate::query::filter::{
    resolve_filter_query, resolve_query_ref_column, FilterContext, FilterValue, Producers,
};
use crate::query::read::QueryResult;

/// The value of `value` in the scope `ctx` describes.
pub(in crate::query::batch) fn resolve_bound_value(
    alias: &str,
    label: fmt::Arguments<'_>,
    value: &FilterValue,
    ctx: &FilterContext<'_>,
) -> Result<QueryValue, BatchError> {
    if let FilterValue::Param { slot } = value {
        return ctx.params.get(&slot.0).cloned().ok_or_else(|| {
            BatchError::query_coded(
                alias,
                "unbound_param",
                format!("$param slot {} is not bound in the current scope", slot.0),
            )
        });
    }
    resolve_filter_query(value, &InnerValue::Null, ctx).ok_or_else(|| BatchError::QueryError {
        alias: alias.to_string(),
        message: format!("{label}: cannot resolve filter value {value:?}"),
        code: None,
    })
}

/// A call parameter: as [`resolve_bound_value`], but a `$query` step into data
/// that is not there is `null`, and a `$query` column leaves out the rows
/// without the field, as `$in` and `for_each` do.
fn resolve_call_param(
    alias: &str,
    label: fmt::Arguments<'_>,
    value: &FilterValue,
    ctx: &FilterContext<'_>,
) -> Result<QueryValue, BatchError> {
    match value {
        FilterValue::Array(items) => items
            .iter()
            .map(|item| resolve_call_param(alias, label, item, ctx))
            .collect::<Result<_, _>>()
            .map(QueryValue::List),
        FilterValue::QueryRef { reference } => {
            let Some(result) = ctx.resolved_refs.get(&reference.op) else {
                return resolve_bound_value(alias, label, value, ctx);
            };
            match reference.steps.as_slice() {
                [NavStep::All, _, ..] => Ok(QueryValue::List(resolve_query_ref_column(
                    result,
                    &reference.steps,
                    ctx.ref_names(&reference.op),
                ))),
                [] | [NavStep::All] => resolve_bound_value(alias, label, value, ctx),
                _ => {
                    Ok(resolve_filter_query(value, &InnerValue::Null, ctx)
                        .unwrap_or(QueryValue::Null))
                }
            }
        }
        _ => resolve_bound_value(alias, label, value, ctx),
    }
}

/// What the parameters of one `Call` are resolved against.
pub struct CallInputs<'a> {
    alias: &'a str,
    resolved_refs: &'a TMap<OpSlot, QueryResult>,
    params: &'a TMap<u64, QueryValue>,
    scalars: ScalarResolver,
    producers: Option<Arc<Producers>>,
}

impl<'a> CallInputs<'a> {
    pub fn new(
        alias: &'a str,
        resolved_refs: &'a TMap<OpSlot, QueryResult>,
        params: &'a TMap<u64, QueryValue>,
        scalars: ScalarResolver,
    ) -> Self {
        Self {
            alias,
            resolved_refs,
            params,
            scalars,
            producers: None,
        }
    }

    /// The dictionaries of the results the parameters may refer to.
    pub fn with_producers(mut self, producers: Option<Arc<Producers>>) -> Self {
        self.producers = producers;
        self
    }

    /// Resolve positional parameters; `interner` is the called repo's, used
    /// for results without a known producer.
    pub fn resolve(
        &self,
        values: &[FilterValue],
        interner: &Interner,
    ) -> Result<Vec<QueryValue>, BatchError> {
        let ctx = FilterContext::new(interner, self.resolved_refs)
            .with_scalars(self.scalars.clone())
            .with_params(self.params)
            .with_producers(self.producers.clone());
        values
            .iter()
            .enumerate()
            .map(|(i, value)| {
                resolve_call_param(self.alias, format_args!("call parameter {i}"), value, &ctx)
            })
            .collect()
    }
}
