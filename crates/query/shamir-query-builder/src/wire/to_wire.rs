use serde::Serialize;
use shamir_query_types::wire::codec::wire_encode;

use super::WireError;

pub trait ToWire: Serialize {
    fn to_msgpack(&self) -> Result<Vec<u8>, WireError> {
        wire_encode(self).map_err(|error| WireError::Encode(error.to_string()))
    }
}

impl<T: Serialize + ?Sized> ToWire for T {}
