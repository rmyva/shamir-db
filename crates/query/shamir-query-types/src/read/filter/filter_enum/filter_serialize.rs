//! Named-form refusal hooks for `Filter`; numeric Serde is derived by `WireCodec`.

use super::filter_type::Filter;
use serde::ser::Error as _;
use serde::Serializer;

pub(super) use super::filter_deserialize::deserialize;

pub(super) fn serialize<S: Serializer>(_: &Filter, _: S) -> Result<S::Ok, S::Error> {
    Err(S::Error::custom("Filter requires numeric wire encoding"))
}
