//! Encode a value using indexed struct keys and enum identifiers.

use serde::Serialize;

use crate::wire::codec::mode::WireModeGuard;
use crate::wire::codec::IndexedKeys;

/// Serialize a value in indexed wire mode. Existing named callers remain unaffected.
pub fn wire_encode<T: Serialize + ?Sized>(value: &T) -> Result<Vec<u8>, rmp_serde::encode::Error> {
    let _mode = WireModeGuard::enter();
    rmp_serde::to_vec(&WireValue(value))
}

struct WireValue<'a, T: ?Sized>(&'a T);

impl<T: Serialize + ?Sized> Serialize for WireValue<'_, T> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(IndexedKeys(serializer))
    }
}
