//! Strict MessagePack decode entry point for indexed wire data.

use serde::de::DeserializeOwned;

use super::mode::WireModeGuard;
use super::StrictIdsError;

/// Deserialize a value while wire mode is enabled for nested manual implementations.
pub fn wire_decode<T: DeserializeOwned>(
    bytes: &[u8],
) -> Result<T, StrictIdsError<rmp_serde::decode::Error>> {
    let _mode = WireModeGuard::enter();
    super::strict_ids::decode(bytes)
}
