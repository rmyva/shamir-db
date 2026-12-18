//! Numeric-only fault contract for row 15.
use serde::de::{self, DeserializeSeed, MapAccess, SeqAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::BTreeSet;
use std::fmt;

use crate::read::{FieldId, IdPath, OpSlot, OutputSlot};

/// Stable fault-code namespace (FK1 §15).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u64)]
pub enum WireFaultCode {
    InvalidRequest = 0,
    UnknownFieldId = 1,
    DictionaryMismatch = 2,
    AccessDenied = 3,
    InternerQuotaExceeded = 4,
    BadSlot = 5,
    Validation = 6,
    UniqueViolation = 7,
    FkViolation = 8,
    UnsupportedOperation = 9,
    Internal = 10,
    ConflictingBinding = 11,
    MissingBinding = 12,
    AmbiguousOutput = 13,
    WalDurability = 14,
    TxConflict = 15,
    VersionConflict = 16,
    WalRequiresReopen = 17,
    WalOutcomeUnknown = 18,
    WalRetentionExceeded = 19,
    CommitAdmissionRefused = 20,
    Cancelled = 21,
    MigrationFrozen = 22,
    CallInTxNotSupported = 23,
    UnboundParam = 24,
    TxExpired = 25,
    SkipAborted = 26,
}

impl WireFaultCode {
    /// The variant for a numeric code; `None` for an unregistered number.
    pub fn from_number(n: u64) -> Option<Self> {
        match n {
            0 => Some(Self::InvalidRequest),
            1 => Some(Self::UnknownFieldId),
            2 => Some(Self::DictionaryMismatch),
            3 => Some(Self::AccessDenied),
            4 => Some(Self::InternerQuotaExceeded),
            5 => Some(Self::BadSlot),
            6 => Some(Self::Validation),
            7 => Some(Self::UniqueViolation),
            8 => Some(Self::FkViolation),
            9 => Some(Self::UnsupportedOperation),
            10 => Some(Self::Internal),
            11 => Some(Self::ConflictingBinding),
            12 => Some(Self::MissingBinding),
            13 => Some(Self::AmbiguousOutput),
            14 => Some(Self::WalDurability),
            15 => Some(Self::TxConflict),
            16 => Some(Self::VersionConflict),
            17 => Some(Self::WalRequiresReopen),
            18 => Some(Self::WalOutcomeUnknown),
            19 => Some(Self::WalRetentionExceeded),
            20 => Some(Self::CommitAdmissionRefused),
            21 => Some(Self::Cancelled),
            22 => Some(Self::MigrationFrozen),
            23 => Some(Self::CallInTxNotSupported),
            24 => Some(Self::UnboundParam),
            25 => Some(Self::TxExpired),
            26 => Some(Self::SkipAborted),
            _ => None,
        }
    }

    /// Stable snake-case label of the code (the batch-error string form).
    pub fn label(self) -> &'static str {
        match self {
            Self::InvalidRequest => "invalid_request",
            Self::UnknownFieldId => "unknown_field_id",
            Self::DictionaryMismatch => "dictionary_mismatch",
            Self::AccessDenied => "access_denied",
            Self::InternerQuotaExceeded => "interner_quota_exceeded",
            Self::BadSlot => "bad_slot",
            Self::Validation => "validation",
            Self::UniqueViolation => "unique_violation",
            Self::FkViolation => "fk_violation",
            Self::UnsupportedOperation => "unsupported_operation",
            Self::Internal => "internal",
            Self::ConflictingBinding => "conflicting_binding",
            Self::MissingBinding => "missing_binding",
            Self::AmbiguousOutput => "ambiguous_output",
            Self::WalDurability => "wal_durability",
            Self::TxConflict => "tx_conflict",
            Self::VersionConflict => "version_conflict",
            Self::WalRequiresReopen => "wal_requires_reopen",
            Self::WalOutcomeUnknown => "wal_outcome_unknown",
            Self::WalRetentionExceeded => "wal_retention_exceeded",
            Self::CommitAdmissionRefused => "commit_admission_refused",
            Self::Cancelled => "cancelled",
            Self::MigrationFrozen => "table_migrating",
            Self::CallInTxNotSupported => "call_in_tx_not_supported",
            Self::UnboundParam => "unbound_param",
            Self::TxExpired => "tx_expired",
            Self::SkipAborted => "skip_aborted",
        }
    }
}

impl Serialize for WireFaultCode {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_u64(*self as u64)
    }
}
impl<'de> Deserialize<'de> for WireFaultCode {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = WireFaultCode;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("fault code 0..=26")
            }
            fn visit_u64<E: de::Error>(self, n: u64) -> Result<Self::Value, E> {
                match n {
                    0 => Ok(WireFaultCode::InvalidRequest),
                    1 => Ok(WireFaultCode::UnknownFieldId),
                    2 => Ok(WireFaultCode::DictionaryMismatch),
                    3 => Ok(WireFaultCode::AccessDenied),
                    4 => Ok(WireFaultCode::InternerQuotaExceeded),
                    5 => Ok(WireFaultCode::BadSlot),
                    6 => Ok(WireFaultCode::Validation),
                    7 => Ok(WireFaultCode::UniqueViolation),
                    8 => Ok(WireFaultCode::FkViolation),
                    9 => Ok(WireFaultCode::UnsupportedOperation),
                    10 => Ok(WireFaultCode::Internal),
                    11 => Ok(WireFaultCode::ConflictingBinding),
                    12 => Ok(WireFaultCode::MissingBinding),
                    13 => Ok(WireFaultCode::AmbiguousOutput),
                    14 => Ok(WireFaultCode::WalDurability),
                    15 => Ok(WireFaultCode::TxConflict),
                    16 => Ok(WireFaultCode::VersionConflict),
                    17 => Ok(WireFaultCode::WalRequiresReopen),
                    18 => Ok(WireFaultCode::WalOutcomeUnknown),
                    19 => Ok(WireFaultCode::WalRetentionExceeded),
                    20 => Ok(WireFaultCode::CommitAdmissionRefused),
                    21 => Ok(WireFaultCode::Cancelled),
                    22 => Ok(WireFaultCode::MigrationFrozen),
                    23 => Ok(WireFaultCode::CallInTxNotSupported),
                    24 => Ok(WireFaultCode::UnboundParam),
                    25 => Ok(WireFaultCode::TxExpired),
                    26 => Ok(WireFaultCode::SkipAborted),
                    _ => Err(E::custom("unknown fault code")),
                }
            }
        }
        // `deserialize_u64` keeps exact MessagePack marker provenance under
        // rmp-serde (`any_num` dispatches signed markers to `visit_i*`), and
        // is the varint path postcard (the persisted DDL-op-status codec)
        // supports; `deserialize_any` is a postcard `WontImplement`.
        d.deserialize_u64(V)
    }
}

/// Maximum leaf faults in WireFault member 10.
const MAX_LEAF_FAULTS: usize = 32;

struct LeafFault(WireFault);

/// WireFault map keys must use unsigned integer markers (FK1 §15);
/// `deserialize_u64` drives this seed through rmp-serde's `any_num` so a
/// signed marker is observed as such and refused even when its value is
/// nonnegative, while staying postcard-compatible (varint keys).
struct UnsignedKey;

impl<'de> Visitor<'de> for UnsignedKey {
    type Value = u64;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an unsigned integer WireFault member key")
    }
    fn visit_u64<E: de::Error>(self, k: u64) -> Result<Self::Value, E> {
        Ok(k)
    }
    fn visit_i8<E: de::Error>(self, _: i8) -> Result<Self::Value, E> {
        Err(E::custom(
            "WireFault member key must use an unsigned integer",
        ))
    }
    fn visit_i16<E: de::Error>(self, _: i16) -> Result<Self::Value, E> {
        Err(E::custom(
            "WireFault member key must use an unsigned integer",
        ))
    }
    fn visit_i32<E: de::Error>(self, _: i32) -> Result<Self::Value, E> {
        Err(E::custom(
            "WireFault member key must use an unsigned integer",
        ))
    }
    fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
        Err(E::custom(
            "WireFault member key must use an unsigned integer",
        ))
    }
    fn visit_i128<E: de::Error>(self, _: i128) -> Result<Self::Value, E> {
        Err(E::custom(
            "WireFault member key must use an unsigned integer",
        ))
    }
    fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
        Err(E::custom(
            "WireFault member key must use an unsigned integer",
        ))
    }
    fn visit_borrowed_str<E: de::Error>(self, _: &'de str) -> Result<Self::Value, E> {
        Err(E::custom(
            "WireFault member key must use an unsigned integer",
        ))
    }
    fn visit_string<E: de::Error>(self, _: String) -> Result<Self::Value, E> {
        Err(E::custom(
            "WireFault member key must use an unsigned integer",
        ))
    }
    fn visit_bytes<E: de::Error>(self, _: &[u8]) -> Result<Self::Value, E> {
        Err(E::custom(
            "WireFault member key must use an unsigned integer",
        ))
    }
    fn visit_borrowed_bytes<E: de::Error>(self, _: &'de [u8]) -> Result<Self::Value, E> {
        Err(E::custom(
            "WireFault member key must use an unsigned integer",
        ))
    }
    fn visit_byte_buf<E: de::Error>(self, _: Vec<u8>) -> Result<Self::Value, E> {
        Err(E::custom(
            "WireFault member key must use an unsigned integer",
        ))
    }
}

impl<'de> DeserializeSeed<'de> for UnsignedKey {
    type Value = u64;
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
        d.deserialize_u64(self)
    }
}

impl<'de> Deserialize<'de> for LeafFault {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct LeafVisitor;
        impl<'de> Visitor<'de> for LeafVisitor {
            type Value = LeafFault;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a numeric leaf WireFault map")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut m: A) -> Result<Self::Value, A::Error> {
                let (
                    mut code,
                    mut repo,
                    mut path,
                    mut op_trace,
                    mut row_index,
                    mut column,
                    mut iteration_index,
                    mut grammar_member,
                    mut numeric_limit,
                ) = (None, None, None, None, None, None, None, None, None);
                let mut seen = BTreeSet::new();
                while let Some(k) = m.next_key_seed(UnsignedKey)? {
                    if !seen.insert(k) {
                        return Err(de::Error::custom("duplicate WireFault member"));
                    }
                    match k {
                        0 => code = Some(m.next_value()?),
                        1 => return Err(de::Error::custom("WireFault member 1 is forbidden")),
                        2 => repo = Some(m.next_value()?),
                        3 => path = Some(m.next_value()?),
                        4 => op_trace = Some(m.next_value()?),
                        5 => row_index = Some(m.next_value()?),
                        6 => column = Some(m.next_value()?),
                        7 => iteration_index = Some(m.next_value()?),
                        8 => grammar_member = Some(m.next_value()?),
                        9 => numeric_limit = Some(m.next_value()?),
                        10 => {
                            return Err(de::Error::custom(
                                "nested WireFault member 10 is forbidden",
                            ))
                        }
                        _ => return Err(de::Error::custom("unknown WireFault member")),
                    }
                }
                let fault = WireFault {
                    code: code.ok_or_else(|| de::Error::missing_field("code"))?,
                    repo,
                    path,
                    op_trace,
                    row_index,
                    column,
                    iteration_index,
                    grammar_member,
                    numeric_limit,
                    faults: None,
                };
                fault.validate().map_err(de::Error::custom)?;
                Ok(LeafFault(fault))
            }
        }
        d.deserialize_map(LeafVisitor)
    }
}

struct RefuseExtraLeaf;

impl<'de> DeserializeSeed<'de> for RefuseExtraLeaf {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, _d: D) -> Result<Self::Value, D::Error> {
        Err(de::Error::custom("too many leaf WireFaults"))
    }
}

struct LeafFaults(Vec<WireFault>);

impl<'de> Deserialize<'de> for LeafFaults {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct LeavesVisitor;
        impl<'de> Visitor<'de> for LeavesVisitor {
            type Value = LeafFaults;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a non-empty sequence of at most 32 leaf WireFault maps")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut leaves = Vec::with_capacity(MAX_LEAF_FAULTS);
                while leaves.len() < MAX_LEAF_FAULTS {
                    match seq.next_element::<LeafFault>()? {
                        Some(leaf) => leaves.push(leaf.0),
                        None => break,
                    }
                }
                if seq.next_element_seed(RefuseExtraLeaf)?.is_some() {
                    return Err(de::Error::custom("too many leaf WireFaults"));
                }
                if leaves.is_empty() {
                    return Err(de::Error::custom("leaf WireFault list must not be empty"));
                }
                Ok(LeafFaults(leaves))
            }
        }
        d.deserialize_seq(LeavesVisitor)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WireFault {
    pub code: WireFaultCode,
    pub repo: Option<u64>,
    pub path: Option<IdPath>,
    pub op_trace: Option<Vec<OpSlot>>,
    pub row_index: Option<u64>,
    pub column: Option<OutputSlot>,
    pub iteration_index: Option<u64>,
    pub grammar_member: Option<u64>,
    pub numeric_limit: Option<u64>,
    /// Bounded leaf faults; nested member-10 faults are forbidden.
    pub faults: Option<Vec<WireFault>>,
}

impl WireFault {
    pub fn code(code: WireFaultCode) -> Self {
        Self {
            code,
            repo: None,
            path: None,
            op_trace: None,
            row_index: None,
            column: None,
            iteration_index: None,
            grammar_member: None,
            numeric_limit: None,
            faults: None,
        }
    }
    fn validate(&self) -> Result<(), &'static str> {
        if let Some(children) = &self.faults {
            if children.is_empty() || children.len() > MAX_LEAF_FAULTS {
                return Err("invalid leaf fault count");
            }
            if children.iter().any(|child| child.faults.is_some()) {
                return Err("WireFault nesting exceeds one level");
            }
        }
        if self.path.is_some() && self.repo.is_none() {
            return Err("fault path requires repo scope");
        }
        if self.code == WireFaultCode::AmbiguousOutput
            && (self.op_trace.is_none() || self.column.is_none())
        {
            return Err("ambiguous output requires op trace and column");
        }
        if self.code != WireFaultCode::AmbiguousOutput
            && (self.op_trace.is_some() || self.column.is_some())
        {
            return Err("op trace and column are only valid for ambiguous output");
        }
        if self.code == WireFaultCode::AmbiguousOutput && self.path.is_some() {
            return Err("ambiguous output has no field path");
        }
        Ok(())
    }
}

impl Serialize for WireFault {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.validate().map_err(serde::ser::Error::custom)?;
        let len = 1
            + usize::from(self.repo.is_some())
            + usize::from(self.path.is_some())
            + usize::from(self.op_trace.is_some())
            + usize::from(self.row_index.is_some())
            + usize::from(self.column.is_some())
            + usize::from(self.iteration_index.is_some())
            + usize::from(self.grammar_member.is_some())
            + usize::from(self.numeric_limit.is_some())
            + usize::from(self.faults.is_some());
        let mut m = s.serialize_map(Some(len))?;
        m.serialize_entry(&0u64, &self.code)?;
        if let Some(v) = self.repo {
            m.serialize_entry(&2u64, &v)?;
        }
        if let Some(v) = &self.path {
            m.serialize_entry(&3u64, v)?;
        }
        if let Some(v) = &self.op_trace {
            m.serialize_entry(&4u64, v)?;
        }
        if let Some(v) = self.row_index {
            m.serialize_entry(&5u64, &v)?;
        }
        if let Some(v) = self.column {
            m.serialize_entry(&6u64, &v)?;
        }
        if let Some(v) = self.iteration_index {
            m.serialize_entry(&7u64, &v)?;
        }
        if let Some(v) = self.grammar_member {
            m.serialize_entry(&8u64, &v)?;
        }
        if let Some(v) = self.numeric_limit {
            m.serialize_entry(&9u64, &v)?;
        }
        if let Some(v) = &self.faults {
            m.serialize_entry(&10u64, v)?;
        }
        m.end()
    }
}

impl<'de> Deserialize<'de> for WireFault {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = WireFault;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a numeric WireFault map")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut m: A) -> Result<Self::Value, A::Error> {
                let (
                    mut code,
                    mut repo,
                    mut path,
                    mut op_trace,
                    mut row_index,
                    mut column,
                    mut iteration_index,
                    mut grammar_member,
                    mut numeric_limit,
                    mut faults,
                ) = (None, None, None, None, None, None, None, None, None, None);
                let mut seen = BTreeSet::new();
                while let Some(k) = m.next_key_seed(UnsignedKey)? {
                    if !seen.insert(k) {
                        return Err(de::Error::custom("duplicate WireFault member"));
                    }
                    match k {
                        0 => code = Some(m.next_value()?),
                        1 => return Err(de::Error::custom("WireFault member 1 is forbidden")),
                        2 => repo = Some(m.next_value()?),
                        3 => path = Some(m.next_value()?),
                        4 => op_trace = Some(m.next_value()?),
                        5 => row_index = Some(m.next_value()?),
                        6 => column = Some(m.next_value()?),
                        7 => iteration_index = Some(m.next_value()?),
                        8 => grammar_member = Some(m.next_value()?),
                        9 => numeric_limit = Some(m.next_value()?),
                        10 => faults = Some(m.next_value::<LeafFaults>()?.0),
                        _ => return Err(de::Error::custom("unknown WireFault member")),
                    }
                }
                let fault = WireFault {
                    code: code.ok_or_else(|| de::Error::missing_field("code"))?,
                    repo,
                    path,
                    op_trace,
                    row_index,
                    column,
                    iteration_index,
                    grammar_member,
                    numeric_limit,
                    faults,
                };
                fault.validate().map_err(de::Error::custom)?;
                Ok(fault)
            }
        }
        d.deserialize_map(V)
    }
}

/// Constructor for a field-scoped fault.
pub fn field_fault(
    code: WireFaultCode,
    repo: u64,
    path: Vec<u64>,
) -> Result<WireFault, &'static str> {
    if path.is_empty() {
        return Err("fault path must not be empty");
    }
    let mut ids = Vec::with_capacity(path.len());
    for id in path {
        ids.push(FieldId::new(id).ok_or("fault path contains invalid field id")?);
    }
    let path = IdPath::new(ids).ok_or("fault path must not be empty")?;
    Ok(WireFault {
        path: Some(path),
        repo: Some(repo),
        ..WireFault::code(code)
    })
}
