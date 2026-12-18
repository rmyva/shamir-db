use serde::de::{self, Deserialize, Deserializer};

/// Deserialize an optional enum while retaining the owning field name in errors.
pub(crate) fn deserialize_optional_field<'de, D, T>(
    deserializer: D,
    field: &'static str,
) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    // Task #2334: the refusal names the static member name but never
    // echoes the offending value (serde's inner message can quote it).
    Option::<T>::deserialize(deserializer).map_err(|_| {
        de::Error::custom(format!(
            "field `{field}`: value violates the member's numeric wire grammar"
        ))
    })
}
