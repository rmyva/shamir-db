//! [`ResponseError`] and the [`BatchResponseExt`] extension trait for
//! typed extraction from [`BatchResponse`].

use shamir_query_types::batch::{BatchResponse, TransactionInfo};
use shamir_query_types::read::{OpSlot, QueryRecord, QueryResult};
use shamir_query_types::wire::WireFault;

use crate::batch::Handle;
use crate::wire::WireError;

// ============================================================================
// ResponseError
// ============================================================================

/// Errors returned by typed extraction methods on `BatchResponseExt`.
#[derive(Debug, thiserror::Error)]
pub enum ResponseError {
    /// The requested alias is not present in the response `results` map.
    #[error("alias '{0}' not found in response results")]
    MissingAlias(String),
    /// The requested row index is out of range for the alias's records.
    #[error("row index {index} out of range for alias '{alias}' (len {len})")]
    RowOutOfRange {
        /// Alias whose records were indexed.
        alias: String,
        /// The index that was requested.
        index: usize,
        /// The actual number of records.
        len: usize,
    },
    /// A record failed to deserialize into the requested type `T`.
    ///
    /// The source is a [`WireError`] from the msgpack round-trip through
    /// `QueryValue`: encoding the record or decoding it into `T` failed.
    #[error("failed to deserialize record for alias '{alias}': {source}")]
    Deserialize {
        /// Alias whose record failed.
        alias: String,
        /// The source codec failure, retaining the encode/decode phase.
        source: WireError,
    },
}

// ============================================================================
// Empty-slice sentinel
// ============================================================================

/// Returned by `rows` / `get_rows` when the alias is absent.
const EMPTY_SLICE: &[QueryRecord] = &[];

// ============================================================================
// Internal deserialization helper
// ============================================================================

#[cfg(test)]
thread_local! {
    static CODEC_SETUP_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn codec_setup() {
    #[cfg(test)]
    CODEC_SETUP_COUNT.with(|count| count.set(count.get() + 1));
}

#[cfg(test)]
pub(super) fn reset_codec_setup_count() {
    CODEC_SETUP_COUNT.with(|count| count.set(0));
}

#[cfg(test)]
pub(super) fn codec_setup_count() -> usize {
    CODEC_SETUP_COUNT.with(std::cell::Cell::get)
}

/// Deserialize a single `QueryRecord` into `T` via a msgpack round-trip
/// through its `QueryValue` representation.
///
/// Encodes the record as msgpack (via `rmp_serde::to_vec_named`) and decodes
/// it into `T` (via `rmp_serde::from_slice`).  Because `QueryValue`'s
/// `Serialize` impl is byte-identical to the msgpack wire encoding, this
/// round-trip is lossless.
fn deserialize_record<T: serde::de::DeserializeOwned>(
    alias: &str,
    record: &QueryRecord,
) -> Result<T, ResponseError> {
    codec_setup();
    let bytes = rmp_serde::to_vec_named(record.as_value().as_ref()).map_err(|error| {
        ResponseError::Deserialize {
            alias: alias.to_owned(),
            source: WireError::Encode(error.to_string()),
        }
    })?;
    rmp_serde::from_slice(&bytes).map_err(|error| ResponseError::Deserialize {
        alias: alias.to_owned(),
        source: WireError::Decode(error.to_string()),
    })
}

/// Extension trait that adds typed extraction helpers to `BatchResponse`.
pub trait BatchResponseExt {
    /// The `QueryResult` for an alias, or `None` if absent.
    /// `result` keyed by numeric op slot. Alias-keyed lookups go through
    /// [`Self::get`] with the registration [`Handle`].
    fn result_slot(&self, slot: u64) -> Option<&QueryResult>;

    /// `result` keyed by a `Handle` (delegates to its numeric slot).
    fn result(&self, handle: &Handle) -> Option<&QueryResult>;

    /// The raw records for an alias (empty slice if absent).
    fn rows(&self, handle: &Handle) -> &[QueryRecord];

    /// Deserialize every record of the op slot a [`Handle`] refers to into `T`.
    ///
    /// Returns `Err(MissingAlias)` if the slot is absent, or
    /// `Err(Deserialize)` if any record fails.
    fn rows_as<T: serde::de::DeserializeOwned>(
        &self,
        handle: &Handle,
    ) -> Result<Vec<T>, ResponseError>;

    /// Deserialize the `index`-th record of an alias into `T`.
    ///
    /// Returns `Err(MissingAlias)` if the alias is absent, or
    /// `Err(RowOutOfRange)` if `index >= len`, or `Err(Deserialize)` on
    /// serde failure.
    fn row_as<T: serde::de::DeserializeOwned>(
        &self,
        handle: &Handle,
        index: usize,
    ) -> Result<T, ResponseError>;

    /// `result` keyed by a `Handle` (delegates to `handle.slot()`).
    fn get(&self, handle: &Handle) -> Option<&QueryResult>;

    /// `rows` keyed by a `Handle`.
    fn get_rows(&self, handle: &Handle) -> &[QueryRecord];

    /// `rows_as` keyed by a `Handle`.
    fn get_as<T: serde::de::DeserializeOwned>(
        &self,
        handle: &Handle,
    ) -> Result<Vec<T>, ResponseError>;

    /// The execution plan (parallel stages of op slots).
    fn execution_plan(&self) -> &[Vec<OpSlot>];

    /// Transaction info, if this was a transactional batch.
    fn transaction(&self) -> Option<&TransactionInfo>;

    /// True if non-transactional OR the tx committed.
    ///
    /// A present tx with `status != "committed"` is the only false case.
    fn is_committed(&self) -> bool;

    /// The typed abort fault, if the tx aborted (FK1 row 15: typed faults,
    /// never forwarded prose).
    fn abort_fault(&self) -> Option<&WireFault>;
}

impl BatchResponseExt for BatchResponse {
    fn result_slot(&self, slot: u64) -> Option<&QueryResult> {
        self.results.get(&OpSlot(slot))
    }

    fn result(&self, handle: &Handle) -> Option<&QueryResult> {
        self.result_slot(handle.slot())
    }

    fn rows(&self, handle: &Handle) -> &[QueryRecord] {
        self.result(handle)
            .map(|qr| qr.records.as_slice())
            .unwrap_or(EMPTY_SLICE)
    }

    fn rows_as<T: serde::de::DeserializeOwned>(
        &self,
        handle: &Handle,
    ) -> Result<Vec<T>, ResponseError> {
        let slot = handle.slot();
        let label = format!("op slot {slot}");
        let qr = self
            .result_slot(slot)
            .ok_or_else(|| ResponseError::MissingAlias(label.clone()))?;
        codec_setup();
        let records: Vec<_> = qr.records.iter().map(|record| record.as_value()).collect();
        let bytes =
            rmp_serde::to_vec_named(&records).map_err(|error| ResponseError::Deserialize {
                alias: label.clone(),
                source: WireError::Encode(error.to_string()),
            })?;
        rmp_serde::from_slice(&bytes).map_err(|error| ResponseError::Deserialize {
            alias: label,
            source: WireError::Decode(error.to_string()),
        })
    }

    fn row_as<T: serde::de::DeserializeOwned>(
        &self,
        handle: &Handle,
        index: usize,
    ) -> Result<T, ResponseError> {
        let slot = handle.slot();
        let label = format!("op slot {slot}");
        let qr = self
            .result_slot(slot)
            .ok_or_else(|| ResponseError::MissingAlias(label.clone()))?;
        let val = qr
            .records
            .get(index)
            .ok_or_else(|| ResponseError::RowOutOfRange {
                alias: label.clone(),
                index,
                len: qr.records.len(),
            })?;
        deserialize_record(&label, val)
    }

    fn get(&self, handle: &Handle) -> Option<&QueryResult> {
        self.result(handle)
    }

    fn get_rows(&self, handle: &Handle) -> &[QueryRecord] {
        self.rows(handle)
    }

    fn get_as<T: serde::de::DeserializeOwned>(
        &self,
        handle: &Handle,
    ) -> Result<Vec<T>, ResponseError> {
        self.rows_as(handle)
    }

    fn execution_plan(&self) -> &[Vec<OpSlot>] {
        &self.execution_plan
    }

    fn transaction(&self) -> Option<&TransactionInfo> {
        self.transaction.as_ref()
    }

    fn is_committed(&self) -> bool {
        match &self.transaction {
            None => true,
            Some(tx) => tx.is_committed(),
        }
    }

    fn abort_fault(&self) -> Option<&WireFault> {
        self.transaction.as_ref().and_then(|tx| tx.reason.as_ref())
    }
}
