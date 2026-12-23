//! Typed extraction over [`QueryValue`] trees for `batch_response_ext`.

use std::borrow::Cow;

use serde::de::value::{Error, SeqDeserializer};
use serde::de::DeserializeOwned;
use shamir_types::codecs::basic::{from_query_value, QueryValueDeserializer};
use shamir_types::types::value::QueryValue;

/// Deserialize `T` directly from a typed [`QueryValue`].
pub(super) fn deserialize_value<T: DeserializeOwned>(value: &QueryValue) -> Result<T, String> {
    from_query_value(value).map_err(|error| error.to_string())
}

/// Deserialize `T` (normally `Vec<Row>`) from a record sequence.
pub(super) fn deserialize_sequence<T: DeserializeOwned>(
    records: &[Cow<'_, QueryValue>],
) -> Result<T, String> {
    let seq = SeqDeserializer::<_, Error>::new(
        records
            .iter()
            .map(|record| QueryValueDeserializer(record.as_ref())),
    );
    T::deserialize(seq).map_err(|error| error.to_string())
}
