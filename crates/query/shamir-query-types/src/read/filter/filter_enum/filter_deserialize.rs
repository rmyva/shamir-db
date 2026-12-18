//! Named-form refusal hook for `Filter`; numeric Serde is derived by `WireCodec`.

use super::filter_type::Filter;
use serde::de::Error as _;
use serde::Deserializer;

pub(super) fn deserialize<'de, D: Deserializer<'de>>(_: D) -> Result<Filter, D::Error> {
    Err(D::Error::custom("Filter requires numeric wire encoding"))
}
