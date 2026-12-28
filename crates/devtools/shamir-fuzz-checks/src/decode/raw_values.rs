//! A decoded result value stays raw until a request names its kind, and a raw
//! value has no encoding. The checks put a named stand-in in its place: the
//! reply then has to encode, and to come back through the same request.

use shamir_query_types::batch::BatchResponse;
use shamir_query_types::read::query_result::{QueryResultValue, QueryResultValueKind};
use shamir_query_types::read::QueryResult;
use shamir_query_types::write::DVal;

/// Puts the stand-in into `result` when its value is raw.
pub(super) fn stand_in(result: &mut QueryResult) -> bool {
    let raw = is_raw(result.value.as_ref());
    if raw {
        result.value = Some(QueryResultValue::Call(DVal::String("stand-in".to_owned())));
    }
    raw
}

/// [`stand_in`] for every result of a batch.
pub(super) fn stand_in_all(response: &mut BatchResponse) -> bool {
    response
        .results
        .values_mut()
        .fold(false, |any, result| stand_in(result) | any)
}

/// Names the stand-in of a decoded `result` again.
pub(super) fn resolve(result: &mut QueryResult) {
    if is_raw(result.value.as_ref()) {
        result.value = result.value.take().map(|value| {
            value
                .resolve(QueryResultValueKind::Call)
                .expect("the stand-in resolves")
        });
    }
}

/// [`resolve`] for every result of a batch.
pub(super) fn resolve_all(response: &mut BatchResponse) {
    response.results.values_mut().for_each(resolve);
}

fn is_raw(value: Option<&QueryResultValue>) -> bool {
    matches!(
        value,
        Some(QueryResultValue::Unresolved(_) | QueryResultValue::UnresolvedRaw(_))
    )
}
