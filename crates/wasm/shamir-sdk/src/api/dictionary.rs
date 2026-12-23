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
use shamir_query_builder::shamir_query_types as sqt;
use shamir_query_builder::write::{
    guest_fault_kind, named_row, DictError, DictionarySnapshot, FieldNames, GuestFaultKind,
    LocalFieldDictionary, SlotLabels,
};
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

    /// Register missing spellings (FK1 §B.4): the requested names go to the
    /// touch import as a msgpack array of UTF-8 names once; the minted ids
    /// in the reply snapshot are merged sparsely in request order. A denial
    /// or a second miss fails closed — the caller sends no data frame.
    pub fn touch(&mut self, names: &[&str]) -> Result<()> {
        let mut unique: Vec<&str> = Vec::with_capacity(names.len());
        for &name in names {
            if !unique.contains(&name) {
                unique.push(name);
            }
        }
        let blob = encode_touch_names(&unique)?;
        let bytes = host_imports::db_touch_fields(&blob)?;
        let repo = self.scope.repo.clone();
        let snapshot = decode_dictionary_reply(&repo, &bytes)?;
        if snapshot.inc.as_slice() != self.scope.incarnation.as_slice() {
            return Err(Error::codec(
                "dictionary touch reply incarnation differs from the held scope",
            ));
        }
        if snapshot.watermark < self.dict.watermark() {
            return Err(Error::codec(
                "dictionary touch reply regresses the watermark",
            ));
        }
        if snapshot.pairs.len() != unique.len() {
            return Err(Error::codec(
                "touch reply cardinality does not match the request",
            ));
        }
        let mut pairs: Vec<(&str, sqt::read::FieldId)> = Vec::with_capacity(unique.len());
        for (name, (id, reply_name)) in unique.iter().copied().zip(&snapshot.pairs) {
            if name != reply_name.as_str() {
                return Err(Error::codec("touch reply names are not in request order"));
            }
            let id = sqt::read::FieldId::new(*id)
                .ok_or_else(|| Error::codec("touch reply carried a zero id"))?;
            pairs.push((name, id));
        }
        let mut merged = self.dict.clone();
        for (name, id) in pairs {
            merged
                .touch(name, id)
                .map_err(|e| Error::codec(format!("merge touched field {name:?}: {e}")))?;
        }
        self.dict = merged;
        Ok(())
    }

    /// Refresh entries above the local watermark (FK1 §B.3) and merge them.
    pub fn refresh(&mut self) -> Result<()> {
        let since = self.dict.watermark();
        let bytes = host_imports::db_refresh(since)?;
        let repo = self.scope.repo.clone();
        let snapshot = decode_dictionary_reply(&repo, &bytes)?;
        if snapshot.inc.as_slice() != self.scope.incarnation.as_slice() {
            return Err(Error::codec(
                "dictionary refresh reply incarnation differs from the held scope",
            ));
        }
        self.dict
            .apply_snapshot(&snapshot)
            .map_err(|e| Error::codec(format!("apply dictionary refresh: {e}")))?;
        self.scope.incarnation = snapshot.inc.to_vec();
        Ok(())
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

/// Names payload for `db_touch_fields`: msgpack array of UTF-8 names in
/// request order. Deduplication is the caller's duty.
fn encode_touch_names(names: &[&str]) -> Result<Vec<u8>> {
    rmp_serde::to_vec(names)
        .map_err(|e| Error::codec_with_source(format!("encode touch names: {e}"), e))
}
