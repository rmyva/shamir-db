use serde::ser::{SerializeMap, Serializer};
use serde::{Deserialize, Serialize};

use crate::batch::SubBatchOp;
use crate::call::CallOp;

/// How matching events are delivered to the subscriber.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)] // dispatch DTO; rarely on the stack
pub enum DeliverMode {
    /// Send the affected records as-is.
    #[default]
    Records,
    /// Send only the record keys (no values).
    Keys,
    /// Execute a reactive sub-batch and send its result.
    Batch(SubBatchOp),
    /// Call a stored function and send its result.
    Call(CallOp),
}

/// Numeric wire adapter for `SubscribeOp::deliver` (no `NumericValue` wrapper,
/// breaking monomorphization recursion on the batch cycle).
pub(crate) struct DeliverModeWire<'a>(pub(crate) &'a DeliverMode);

impl Serialize for DeliverModeWire<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            DeliverMode::Records => serializer.serialize_u32(0),
            DeliverMode::Keys => serializer.serialize_u32(1),
            DeliverMode::Batch(sub) => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&2u32, sub)?;
                map.end()
            }
            DeliverMode::Call(call) => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&3u32, &CallOpWire(call))?;
                map.end()
            }
        }
    }
}

/// Numeric wire adapter for a `DeliverMode::Call` payload: bare map
/// `{0: call, 1: params if non-empty, 2: repo}`.
struct CallOpWire<'a>(&'a CallOp);

impl Serialize for CallOpWire<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let len = 2 + usize::from(!self.0.params.is_empty());
        let mut map = serializer.serialize_map(Some(len))?;
        map.serialize_entry(&0u64, &self.0.call)?;
        if !self.0.params.is_empty() {
            map.serialize_entry(&1u64, &self.0.params)?;
        }
        map.serialize_entry(&2u64, &self.0.repo)?;
        map.end()
    }
}
