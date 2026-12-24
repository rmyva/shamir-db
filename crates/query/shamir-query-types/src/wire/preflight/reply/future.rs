//! Error replies of a newer server: an unregistered fault code and unknown
//! members are read instead of refused. The strict decoder stays the first
//! one asked; this is consulted only after it refused.

use std::collections::BTreeMap;
use std::fmt;

use serde::de::{self, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};

use crate::wire::preflight::raw_cursor::walk_raw_body;
use crate::wire::scalars::wire_fault::{WireFault, WireFaultCode};

/// Numeric id of `DbResponse::Error`.
const ERROR_REPLY_ID: u64 = 14;
const MAX_LEAF_FAULTS: usize = 32;

/// What an error reply the strict decoder refused still says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FutureFault {
    /// A registered code; members this build does not know were dropped.
    Known(Box<WireFault>),
    /// A code registered after this build.
    Unknown(u64),
}

/// The outward spelling of an unregistered fault code.
pub fn unknown_fault_label(number: u64) -> String {
    format!("unknown_fault({number})")
}

/// The number inside [`unknown_fault_label`].
pub fn unknown_fault_number(label: &str) -> Option<u64> {
    label
        .strip_prefix("unknown_fault(")?
        .strip_suffix(')')?
        .parse()
        .ok()
}

/// The error reply `{14: {0: number}}`, for a binding that hands on a code it
/// has no type for.
pub fn encode_future_fault(number: u64) -> Result<Vec<u8>, rmp_serde::encode::Error> {
    rmp_serde::to_vec(&BTreeMap::from([(
        ERROR_REPLY_ID,
        BTreeMap::from([(0u64, number)]),
    )]))
}

/// The fault of an error reply; `None` when `body` is not one.
pub fn decode_future_fault(body: &[u8]) -> Option<FutureFault> {
    walk_raw_body(body).ok()?;
    let mut root: BTreeMap<u64, Lenient> = rmp_serde::from_slice(body).ok()?;
    if root.len() != 1 {
        return None;
    }
    root.remove(&ERROR_REPLY_ID).map(|fault| fault.0)
}

struct Lenient(FutureFault);

impl<'de> Deserialize<'de> for Lenient {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Lenient;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a WireFault map")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut m: A) -> Result<Lenient, A::Error> {
                let mut number: Option<u64> = None;
                let mut fault = WireFault::code(WireFaultCode::Internal);
                while let Some(key) = m.next_key::<u64>()? {
                    let unregistered =
                        number.is_some_and(|n| WireFaultCode::from_number(n).is_none());
                    match key {
                        0 => number = Some(m.next_value()?),
                        _ if unregistered => {
                            m.next_value::<IgnoredAny>()?;
                        }
                        2 => fault.repo = Some(m.next_value()?),
                        3 => fault.path = Some(m.next_value()?),
                        4 => fault.op_trace = Some(m.next_value()?),
                        5 => fault.row_index = Some(m.next_value()?),
                        6 => fault.column = Some(m.next_value()?),
                        7 => fault.iteration_index = Some(m.next_value()?),
                        8 => fault.grammar_member = Some(m.next_value()?),
                        9 => fault.numeric_limit = Some(m.next_value()?),
                        10 => {
                            let leaves = m.next_value::<Leaves>()?.0;
                            fault.faults = (!leaves.is_empty()).then_some(leaves);
                        }
                        _ => {
                            m.next_value::<IgnoredAny>()?;
                        }
                    }
                }
                let number = number.ok_or_else(|| de::Error::missing_field("code"))?;
                Ok(Lenient(match WireFaultCode::from_number(number) {
                    Some(code) => {
                        fault.code = code;
                        FutureFault::Known(Box::new(fault))
                    }
                    None => FutureFault::Unknown(number),
                }))
            }
        }
        d.deserialize_map(V)
    }
}

/// Leaf faults; a leaf with an unregistered code is left out.
struct Leaves(Vec<WireFault>);

impl<'de> Deserialize<'de> for Leaves {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Leaves;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("at most 32 leaf WireFault maps")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Leaves, A::Error> {
                let mut leaves = Vec::new();
                let mut seen = 0usize;
                while let Some(leaf) = seq.next_element::<Lenient>()? {
                    seen += 1;
                    if seen > MAX_LEAF_FAULTS {
                        return Err(de::Error::custom("too many leaf WireFaults"));
                    }
                    if let FutureFault::Known(mut fault) = leaf.0 {
                        fault.faults = None;
                        leaves.push(*fault);
                    }
                }
                Ok(Leaves(leaves))
            }
        }
        d.deserialize_seq(V)
    }
}
