//! [`SubBatchOp`] — a nested sub-batch with explicit parameter bindings.

use serde::de::{Deserializer, Error as DeError, MapAccess, Visitor};
use serde::ser::{Error as SerError, SerializeMap, Serializer};
use serde::Deserialize;

use std::fmt;

use crate::filter::FilterValue;
use crate::read::BindingSlot;
use shamir_collections::TMap;

use crate::batch::batch_request::BatchRequest;

/// A sub-batch — a nested BatchRequest with explicit parameter bindings.
///
/// `bind` is decoded strictly (field-id-wire §7): binding slots must be
/// unsigned integers (no signed numeric aliases — enforced by
/// [`BindingSlot`]'s own visitor), and a duplicate decoded slot is refused
/// before any typed [`SubBatchOp`] value is returned, so an ordinary
/// `IndexMap` insert can never silently collapse two declared bindings.
#[derive(Debug, Clone, PartialEq)]
pub struct SubBatchOp {
    pub batch: BatchRequest,
    pub bind: TMap<BindingSlot, FilterValue>,
}

impl serde::Serialize for SubBatchOp {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        // §B.6: a nested batch inherits the outer scope table and must not
        // re-declare member 13. Refuse before emitting anything.
        if !self.batch.scopes.is_empty() {
            return Err(SerError::custom(NESTED_SCOPES));
        }
        // Wire map slot order: `{0 batch, 1 bind}`; an empty `bind` map is
        // omitted entirely (matching the decoder's `#[serde(default)]`).
        let members = 1 + (!self.bind.is_empty()) as usize;
        let mut map = serializer.serialize_map(Some(members))?;
        map.serialize_entry(&0u64, &self.batch)?;
        if !self.bind.is_empty() {
            map.serialize_entry(&1u64, &self.bind)?;
        }
        map.end()
    }
}

/// Duplicate-slot refusal message. Static: no untrusted bytes are echoed.
const DUPLICATE_BIND_SLOT: &str = "duplicate binding slot in sub-batch bind map";

/// Nested `scopes` refusal. Static: no untrusted bytes are echoed.
const NESTED_SCOPES: &str = "nested sub-batch must not re-declare scopes (§B.6: nested batches inherit the outer scope table)";

/// The `bind` member as a strict map: every entry must carry a fresh slot.
#[derive(Default)]
struct StrictBind(TMap<BindingSlot, FilterValue>);

impl<'de> Deserialize<'de> for StrictBind {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct BindVisitor;

        impl<'de> Visitor<'de> for BindVisitor {
            type Value = StrictBind;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a map of unsigned binding slots to filter values")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut bind = TMap::default();
                while let Some((slot, value)) = map.next_entry::<BindingSlot, FilterValue>()? {
                    if bind.insert(slot, value).is_some() {
                        return Err(DeError::custom(DUPLICATE_BIND_SLOT));
                    }
                }
                Ok(StrictBind(bind))
            }
        }

        deserializer.deserialize_map(BindVisitor)
    }
}

impl<'de> Deserialize<'de> for SubBatchOp {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct SubBatchOpWire {
            // §B.6: member 13 belongs to the outer request only; the nested
            // decoder refuses any scopes presence before conversion.
            #[serde(deserialize_with = "BatchRequest::deserialize_nested")]
            batch: BatchRequest,
            #[serde(default)]
            bind: StrictBind,
        }

        let wire = SubBatchOpWire::deserialize(deserializer)?;
        Ok(SubBatchOp {
            batch: wire.batch,
            bind: wire.bind.0,
        })
    }
}
