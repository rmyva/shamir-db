//! Guest field dictionary on the numeric wire (FKD1 lanes 1/2/6).
//!
//! The guest is a numeric peer: it obtains the repo's dictionary snapshot
//! through the `db_dictionary` / `db_touch_fields` / `db_refresh` host
//! imports, builds the shared [`LocalFieldDictionary`], stamps every batch
//! with the matching `ScopeTable` (`[[repo, Inc]]`), and decodes numeric
//! responses — results by [`OpSlot`], `K(F)` row keys through the reverse
//! dictionary, flat numeric [`WireFault`]s through the shared fault table.

use crate::error::{Error, Result};
use crate::host_imports;
use crate::Value;
use shamir_query_builder::dict::{
    guest_fault_kind, named_row, DictError, DictionarySnapshot, FieldNames, GuestFaultKind,
    LocalFieldDictionary, SlotLabels,
};
use shamir_query_builder::shamir_query_types as sqt;
use shamir_query_builder::BatchResponse;
use sqt::read::{OpSlot, QueryRecord, ScopeTable};
use sqt::wire::codec::wire_decode;
use sqt::wire::WireFault;

/// Resolver + wire scope for one repo, built together (FK1 §B): every op
/// lowered with `dict` runs in a batch carrying `scope`.
#[derive(Debug, Clone)]
pub struct FieldScope {
    /// Published name → `FieldId` dictionary for the repo.
    pub dict: LocalFieldDictionary,
    /// Wire scope `{repo, incarnation}` stamped onto every batch.
    pub scope: ScopeTable,
}

impl FieldScope {
    /// Dump the implicit repo's dictionary and build the scope from its
    /// incarnation (`[[repo, Inc]]`, the guest's single implicit repo).
    pub fn load(repo: &str) -> Result<Self> {
        let bytes = host_imports::db_dictionary()?;
        let snapshot = decode_dictionary_reply(repo, &bytes)?;
        let scope = ScopeTable {
            repo: repo.to_owned(),
            incarnation: snapshot.inc.to_vec(),
        };
        let dict = LocalFieldDictionary::from_snapshot(snapshot)
            .map_err(|e| Error::codec(format!("load field dictionary: {e}")))?;
        Ok(Self { dict, scope })
    }

    /// Register missing spellings (FK1 §B.4): the names blob goes to the
    /// touch import once; the minted ids are merged sparsely. A denial or a
    /// second miss fails closed — the caller sends no data frame.
    pub fn touch(&mut self, names: &[&str]) -> Result<()> {
        let blob = names_blob(names);
        let bytes = host_imports::db_touch_fields(&blob)?;
        let ids = decode_touch_reply(&bytes)?;
        if ids.len() != names.len() {
            return Err(Error::codec(
                "touch reply cardinality does not match the request",
            ));
        }
        for (name, id) in names.iter().zip(ids) {
            let id = sqt::read::FieldId::new(id)
                .ok_or_else(|| Error::codec("touch reply carried a zero id"))?;
            self.dict
                .touch(name, id)
                .map_err(|e| Error::codec(format!("merge touched field {name:?}: {e}")))?;
        }
        Ok(())
    }

    /// Refresh entries above the local watermark (FK1 §B.3) and merge them.
    pub fn refresh(&mut self) -> Result<()> {
        let since = self.dict.watermark();
        let bytes = host_imports::db_refresh(since)?;
        let repo = self.scope.repo.clone();
        let snapshot = decode_dictionary_reply(&repo, &bytes)?;
        self.scope.incarnation = snapshot.inc.to_vec();
        self.dict
            .apply_snapshot(&snapshot)
            .map_err(|e| Error::codec(format!("apply dictionary refresh: {e}")))
    }

    /// Reverse view for response decode.
    pub fn names(&self) -> FieldNames {
        self.dict.reverse()
    }

    /// Decode the records of one op slot into name-keyed guest [`Value`]
    /// maps (FKD1 §4.2 — the sanctioned WASM-boundary spelling adapter). An
    /// unknown row id triggers one refresh of the producing repo and a retry
    /// of the same buffered record; a second miss fails closed.
    pub fn named_rows(
        &self,
        resp: &BatchResponse,
        slot: OpSlot,
        labels: &SlotLabels,
    ) -> Result<Vec<Value>> {
        let results = resp
            .results
            .get(&slot)
            .ok_or_else(|| Error::codec(format!("no result for op slot {}", slot.0)))?;
        let mut rows = Vec::with_capacity(results.records.len());
        for record in &results.records {
            rows.push(self.named_row(record, labels)?);
        }
        Ok(rows)
    }

    /// Decode one record into a name-keyed map (map rows) or a scalar value
    /// (non-map `Full`/`Result` rows).
    pub fn named_row(&self, record: &QueryRecord, labels: &SlotLabels) -> Result<Value> {
        let names = self.names();
        match named_row(record, &names, labels) {
            Ok(row) => value_from_query(&row),
            Err(DictError::UnknownFieldId(_)) => {
                // One refresh of the producing repo, then retry the same
                // buffered record (FK1 §B.4). Never touch by id, never guess.
                let mut refreshed = self.clone();
                refreshed.refresh()?;
                let names = refreshed.names();
                let row = named_row(record, &names, labels).map_err(dict_error)?;
                value_from_query(&row)
            }
            Err(e) => Err(dict_error(e)),
        }
    }
}

/// Transcode a name-keyed map / scalar from the shared view types into the
/// guest [`Value`] (wire-compatible via MessagePack; the guest crate does not
/// depend on `shamir-types` directly).
fn value_from_query<T: serde::Serialize>(value: &T) -> Result<Value> {
    let bytes = rmp_serde::to_vec(value)
        .map_err(|e| Error::codec_with_source(format!("re-encode named row: {e}"), e))?;
    rmp_serde::from_slice(&bytes)
        .map_err(|e| Error::codec_with_source(format!("re-decode named row: {e}"), e))
}

/// Typed dictionary refusal → guest error, fail-closed.
fn dict_error(e: DictError) -> Error {
    Error::codec(format!("named row decode: {e}"))
}

/// Decode a dictionary snapshot payload; a flat numeric `WireFault` becomes
/// a guest error via the shared fault table. Anything else is a codec error.
fn decode_dictionary_reply(repo: &str, bytes: &[u8]) -> Result<DictionarySnapshot> {
    if let Ok(snapshot) = DictionarySnapshot::decode(repo, bytes) {
        return Ok(snapshot);
    }
    if let Ok(fault) = wire_decode::<WireFault>(bytes) {
        return Err(fault_error(&fault));
    }
    Err(Error::codec("decode dictionary reply"))
}

/// Decode a touch reply: ids in request order (`[F…]`), or a flat fault.
fn decode_touch_reply(bytes: &[u8]) -> Result<Vec<u64>> {
    if let Ok(ids) = rmp_serde::from_slice::<Vec<u64>>(bytes) {
        return Ok(ids);
    }
    if let Ok(fault) = wire_decode::<WireFault>(bytes) {
        return Err(fault_error(&fault));
    }
    Err(Error::codec("decode touch reply"))
}

/// Decode a `db_execute` reply: numeric [`BatchResponse`], or a flat numeric
/// `WireFault` mapped through the shared fault table. Anything else is a
/// codec error.
pub(crate) fn decode_execute_reply(bytes: &[u8]) -> Result<BatchResponse> {
    if let Ok(resp) = wire_decode::<BatchResponse>(bytes) {
        return Ok(resp);
    }
    if let Ok(fault) = wire_decode::<WireFault>(bytes) {
        return Err(fault_error(&fault));
    }
    Err(Error::codec("execute: decode response"))
}

/// Map a flat numeric fault to a guest error kind through the shared fault
/// table (FKD1 §4.3): kind 1 carries the numeric code; no free text labels.
pub fn fault_error(fault: &WireFault) -> Error {
    match guest_fault_kind(fault.code) {
        GuestFaultKind::DbError(code) => {
            Error::host(format!("db fault {} ({})", code as u64, code.label()))
        }
        GuestFaultKind::BatchReferenceUnresolved => {
            Error::invalid_argument("batch reference did not resolve to the expected scalar")
        }
        GuestFaultKind::MalformedShape => Error::codec("malformed response shape"),
    }
}

/// Names blob for `db_touch_fields`: `u32` LE name count, then per name a
/// `u32` LE byte length + UTF-8 bytes. Deduplication is the caller's duty.
fn names_blob(names: &[&str]) -> Vec<u8> {
    let mut blob = Vec::with_capacity(4 + names.len() * 8);
    blob.extend_from_slice(&(names.len() as u32).to_le_bytes());
    for name in names {
        blob.extend_from_slice(&(name.len() as u32).to_le_bytes());
        blob.extend_from_slice(name.as_bytes());
    }
    blob
}
