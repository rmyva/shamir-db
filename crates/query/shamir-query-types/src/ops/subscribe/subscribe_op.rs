use serde::ser::{SerializeMap, Serializer};
use serde::{Deserialize, Serialize};

use super::deliver_mode::DeliverMode;
use super::source::SubscriptionSource;

/// Subscribe to table change events.
///
/// Wire discriminator key: `"subscribe"`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubscribeOp {
    pub subscribe: Vec<SubscriptionSource>,
    #[serde(default)]
    pub deliver: DeliverMode,
    #[serde(default)]
    pub initial: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_version: Option<u64>,
    /// Ask for the table incarnation on every record and key change. Older
    /// servers refuse the member.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub incarnations: bool,
}

/// Numeric wire adapter for `BatchOp::Subscribe` (no `NumericValue` wrapper,
/// breaking monomorphization recursion on the batch cycle).
pub(crate) struct SubscribeOpWire<'a>(pub(crate) &'a SubscribeOp);

impl Serialize for SubscribeOpWire<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let len = 3 + usize::from(self.0.from_version.is_some()) + usize::from(self.0.incarnations);
        let mut map = serializer.serialize_map(Some(len))?;
        map.serialize_entry(
            &0u64,
            &super::source::SubscriptionSourcesWire(&self.0.subscribe),
        )?;
        map.serialize_entry(
            &1u64,
            &super::deliver_mode::DeliverModeWire(&self.0.deliver),
        )?;
        map.serialize_entry(&2u64, &self.0.initial)?;
        if let Some(v) = &self.0.from_version {
            map.serialize_entry(&3u64, v)?;
        }
        if self.0.incarnations {
            map.serialize_entry(&4u64, &true)?;
        }
        map.end()
    }
}
