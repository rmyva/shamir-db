//! [`TransactionInfo`] — MVCC transaction metadata in batch responses.

use crate::batch::VisibilityState;
use crate::wire::{WireFault, WireFaultCode};
use serde::{Deserialize, Deserializer, Serialize};

/// Numeric transaction outcome on row 15.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransactionStatus {
    Committed,
    Aborted,
    Indeterminate,
}

impl Serialize for TransactionStatus {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u64(match self {
            Self::Committed => 0,
            Self::Aborted => 1,
            Self::Indeterminate => 2,
        })
    }
}

impl<'de> Deserialize<'de> for TransactionStatus {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct StatusVisitor;
        impl<'de> serde::de::Visitor<'de> for StatusVisitor {
            type Value = TransactionStatus;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("transaction status 0, 1, or 2")
            }
            fn visit_u64<E: serde::de::Error>(self, value: u64) -> Result<Self::Value, E> {
                match value {
                    0 => Ok(TransactionStatus::Committed),
                    1 => Ok(TransactionStatus::Aborted),
                    2 => Ok(TransactionStatus::Indeterminate),
                    _ => Err(E::custom("unknown transaction status")),
                }
            }
        }
        deserializer.deserialize_any(StatusVisitor)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TransactionInfo {
    /// Transaction ID (monotonic per repo).
    pub tx_id: u64,

    /// Numeric outcome: 0 committed, 1 aborted, 2 indeterminate.
    pub status: TransactionStatus,

    /// Human-readable abort diagnostic (null when committed; omitted for
    /// indeterminate, whose `error` is `"wal_outcome_unknown"`).
    ///
    /// Legacy plan-error debug text is distinct from the literal
    /// `"skip_aborted"` plan-level label; commit-time classifications may
    /// also be retained here. Do not parse `reason` for a stable code:
    /// [`Self::abort_code`] is authoritative when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<WireFault>,

    /// Stable code of the operation that aborted the transaction (for
    /// example `"call_in_tx_not_supported"` or `"skip_aborted"`).
    /// Commit-time classifications use their stable label here when one
    /// exists; this is the authoritative machine-readable abort code.
    ///
    /// Absent when the abort carries no stable code, and for committed and
    /// indeterminate outcomes (neither aborts at the plan level).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub abort_code: Option<u64>,

    /// Published commit error; does not change committed status or abort reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<WireFault>,

    /// MVCC snapshot version the tx read from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_version: Option<u64>,

    /// Committed version for committed outcomes, the ATTEMPTED version (no
    /// success claim) for indeterminate outcomes, absent for aborted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_version: Option<u64>,

    /// Whether the commit's projections (data → main store, counters,
    /// secondary indexes, HNSW graph) materialized inline on the commit
    /// path.
    ///
    /// Inline projections do not establish repository-prefix visibility.
    /// Inspect `visibility` independently, including on reopen.
    ///
    /// Only meaningful when `status == "committed"`. Defaults to `true`
    /// so payloads serialized before this field existed (and clients
    /// that omit it) deserialize to the fully-materialized common case.
    #[serde(default = "default_materialized")]
    pub materialized: bool,

    /// Required for committed outcomes; absent for aborted outcomes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub visibility: Option<VisibilityState>,
}

fn default_materialized() -> bool {
    true
}

impl TransactionInfo {
    pub fn committed(
        tx_id: u64,
        snapshot_version: u64,
        commit_version: u64,
        materialized: bool,
    ) -> Self {
        Self {
            tx_id,
            status: TransactionStatus::Committed,
            reason: None,
            abort_code: None,
            error: None,
            snapshot_version: Some(snapshot_version),
            commit_version: Some(commit_version),
            materialized,
            visibility: Some(VisibilityState::Visible),
        }
    }

    pub fn committed_with_error(
        tx_id: u64,
        snapshot_version: u64,
        commit_version: u64,
        materialized: bool,
        error: WireFault,
    ) -> Self {
        let mut info = Self::committed(tx_id, snapshot_version, commit_version, materialized);
        info.error = Some(error);
        info
    }

    /// Abort carrying the typed fault of the operation that aborted the
    /// transaction. The fault is the authoritative classification: `reason`
    /// carries the full fault (repo/path/op slots included when known) and
    /// `abort_code` mirrors its numeric code.
    pub fn aborted(tx_id: u64, fault: WireFault) -> Self {
        Self {
            tx_id,
            status: TransactionStatus::Aborted,
            abort_code: Some(fault.code as u64),
            reason: Some(fault),
            error: None,
            snapshot_version: None,
            commit_version: None,
            // Aborted txs never materialize; default is irrelevant to the
            // client because `status` already disambiguates.
            materialized: true,
            visibility: None,
        }
    }

    /// An indeterminate outcome reports the ATTEMPTED commit version without
    /// claiming success — the `indeterminate` status and the
    /// `wal_outcome_unknown` error carry the uncertainty; WAL replay after
    /// reopen decides (CRC-valid frame = committed at this version;
    /// missing/torn = never written).
    pub fn indeterminate(tx_id: u64, snapshot_version: u64, commit_version: u64) -> Self {
        Self {
            tx_id,
            status: TransactionStatus::Indeterminate,
            reason: None,
            abort_code: None,
            error: Some(WireFault::code(WireFaultCode::WalOutcomeUnknown)),
            snapshot_version: Some(snapshot_version),
            commit_version: Some(commit_version),
            materialized: false,
            visibility: None,
        }
    }

    /// Set the orthogonal visibility observation without changing commit status.
    pub fn with_visibility(mut self, visibility: VisibilityState) -> Self {
        self.visibility = Some(visibility);
        self
    }

    /// Attach the stable code of the operation that aborted the transaction.
    pub fn with_abort_code(mut self, code: u64) -> Self {
        self.abort_code = Some(code);
        self
    }

    pub fn is_visible(&self) -> bool {
        self.is_committed() && self.visibility == Some(VisibilityState::Visible)
    }

    /// Validate the v3 metadata contract, including sampled-prefix arithmetic.
    ///
    /// Enforced: a committed outcome requires `visibility` and no `reason`; an
    /// aborted outcome requires no `visibility`; an indeterminate outcome
    /// requires no `visibility`, no `reason`, and a `commit_version`.
    /// `abort_code` is advisory metadata and never affects validity, so no
    /// existing construction path (including old payloads without the field)
    /// can fail this check because of it.
    pub fn validate(&self) -> Result<(), &'static str> {
        match (self.status, self.visibility) {
            (TransactionStatus::Committed, Some(visibility)) if self.reason.is_none() => {
                visibility.validate()
            }
            (TransactionStatus::Aborted, None) => Ok(()),
            (TransactionStatus::Indeterminate, None)
                if self.reason.is_none() && self.commit_version.is_some() =>
            {
                Ok(())
            }
            _ => Err("malformed transaction visibility metadata"),
        }
    }

    pub fn is_committed(&self) -> bool {
        self.status == TransactionStatus::Committed
    }

    pub fn is_indeterminate(&self) -> bool {
        self.status == TransactionStatus::Indeterminate
    }
}

impl<'de> Deserialize<'de> for TransactionInfo {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // Decode named fields before enforcing the cross-field v3 invariant.
        #[derive(Deserialize)]
        struct Fields {
            tx_id: u64,
            status: TransactionStatus,
            reason: Option<WireFault>,
            #[serde(default)]
            abort_code: Option<u64>,
            error: Option<WireFault>,
            snapshot_version: Option<u64>,
            commit_version: Option<u64>,
            #[serde(default = "default_materialized")]
            materialized: bool,
            visibility: Option<VisibilityState>,
        }
        let fields = Fields::deserialize(deserializer)?;
        let info = Self {
            tx_id: fields.tx_id,
            status: fields.status,
            reason: fields.reason,
            abort_code: fields.abort_code,
            error: fields.error,
            snapshot_version: fields.snapshot_version,
            commit_version: fields.commit_version,
            materialized: fields.materialized,
            visibility: fields.visibility,
        };
        info.validate().map_err(serde::de::Error::custom)?;
        Ok(info)
    }
}
