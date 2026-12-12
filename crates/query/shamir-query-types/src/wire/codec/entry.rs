use std::cell::Cell;
use std::io::Cursor;

use serde::{de::DeserializeOwned, Serialize};

use super::{
    external_enum::{
        EXTERNAL_ENUM_INVALID_IDENTIFIER, EXTERNAL_ENUM_INVALID_SHAPE,
        EXTERNAL_ENUM_MULTIPLE_ENTRIES,
    },
    indexed_keys::IndexedKeys,
    strict_ids::StrictIdsError,
};

thread_local! {
    static WIRE_MODE: Cell<bool> = const { Cell::new(false) };
}

struct WireModeGuard {
    previous: bool,
}

impl WireModeGuard {
    fn install() -> Self {
        let previous = WIRE_MODE.with(|mode| mode.replace(true));
        Self { previous }
    }
}

impl Drop for WireModeGuard {
    fn drop(&mut self) {
        WIRE_MODE.with(|mode| mode.set(self.previous));
    }
}

struct NamedModeGuard {
    previous: bool,
}

impl NamedModeGuard {
    fn install() -> Self {
        let previous = WIRE_MODE.with(|mode| mode.replace(false));
        Self { previous }
    }
}

impl Drop for NamedModeGuard {
    fn drop(&mut self) {
        WIRE_MODE.with(|mode| mode.set(self.previous));
    }
}

pub fn is_wire_mode() -> bool {
    WIRE_MODE.with(Cell::get)
}

/// Run `f` with the wire-mode flag OFF, restoring the previous value after.
///
/// Marker-map conversions (`$fn`/`$expr`/`$cond` write-slot operands) take
/// NAMED-shape data even when they run inside a wire-mode encode/decode;
/// this is the sanctioned way to decode such a tree consistently named
/// without leaking the mode change to the caller's own serialization.
pub fn with_named_mode<R>(f: impl FnOnce() -> R) -> R {
    let _guard = NamedModeGuard::install();
    f()
}

pub fn wire_encode<T: Serialize + ?Sized>(value: &T) -> Result<Vec<u8>, rmp_serde::encode::Error> {
    let _guard = WireModeGuard::install();
    let mut serializer = rmp_serde::Serializer::new(Vec::new());
    value.serialize(IndexedKeys(&mut serializer))?;
    Ok(serializer.into_inner())
}

pub fn wire_decode<T: DeserializeOwned>(
    bytes: &[u8],
) -> Result<T, StrictIdsError<rmp_serde::decode::Error>> {
    let _guard = WireModeGuard::install();
    let mut deserializer = rmp_serde::Deserializer::new(Cursor::new(bytes));
    let value = T::deserialize(super::strict_ids::StrictIds::new(&mut deserializer))
        .map_err(StrictIdsError::Decode)
        .map_err(map_decode_error)?;
    if deserializer.position() != bytes.len() as u64 {
        return Err(StrictIdsError::Decode(rmp_serde::decode::Error::Syntax(
            "trailing bytes after MessagePack value".to_owned(),
        )));
    }
    Ok(value)
}

fn map_decode_error(
    error: StrictIdsError<rmp_serde::decode::Error>,
) -> StrictIdsError<rmp_serde::decode::Error> {
    match error {
        StrictIdsError::Decode(rmp_serde::decode::Error::Syntax(message))
            if message == EXTERNAL_ENUM_INVALID_IDENTIFIER
                || matches!(
                    message.as_str(),
                    "StrictIds: identifier rejected: signed marker"
                        | "StrictIds: identifier rejected: string"
                        | "StrictIds: identifier rejected: bytes"
                        | "StrictIds: identifier rejected: string enum tag"
                ) =>
        {
            StrictIdsError::InvalidIdentifier
        }
        StrictIdsError::Decode(rmp_serde::decode::Error::Syntax(message))
            if message == "StrictIds: positional struct rejected"
                || message == "StrictIds: positional struct variant rejected" =>
        {
            StrictIdsError::PositionalStruct
        }
        StrictIdsError::Decode(rmp_serde::decode::Error::Syntax(message))
            if message == EXTERNAL_ENUM_MULTIPLE_ENTRIES =>
        {
            StrictIdsError::MultipleEntries
        }
        StrictIdsError::Decode(rmp_serde::decode::Error::Syntax(message))
            if message == EXTERNAL_ENUM_INVALID_SHAPE =>
        {
            StrictIdsError::InvalidShape
        }
        error => error,
    }
}
