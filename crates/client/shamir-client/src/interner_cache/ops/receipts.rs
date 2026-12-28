//! Dictionary receipt (reply record 21) decoding, validation and merging.

use std::collections::BTreeSet;

use shamir_collections::TFxMap;
use shamir_query_types::admin::{DictionaryDumpReceipt, DictionaryReceipt};
use shamir_query_types::batch::BatchResponse;
use shamir_query_types::read::{OpSlot, QueryRecord, TypedReplyDto};

use crate::error::ClientError;
use crate::interner_cache::{DictionaryCache, FieldMap};

/// The reply row for ops 60/61 is the typed record 21
/// (`TypedReplyDto::DictionaryReceipt`). A reply of any other kind or a
/// wrong member is a typed protocol error naming the expected record 21 and
/// what arrived.
pub(super) fn decode_dictionary_receipt(
    resp: &BatchResponse,
    slot: OpSlot,
    ctx: &str,
) -> Result<DictionaryReceipt, ClientError> {
    let label = format!("op slot {}", slot.0);
    let result = resp
        .results
        .get(&slot)
        .ok_or_else(|| ClientError::Protocol(format!("{ctx}: missing result for {label}")))?;
    let [record] = result.records.as_slice() else {
        return Err(ClientError::Protocol(format!(
            "{ctx}: expected reply record 21 (DictionaryReceipt), got no records at {label}"
        )));
    };
    let QueryRecord::TypedReply(reply) = record else {
        return Err(ClientError::Protocol(format!(
            "{ctx}: expected reply record 21 (DictionaryReceipt) at {label}, got record kind {}",
            record_kind_name(record)
        )));
    };
    match reply.as_ref() {
        TypedReplyDto::DictionaryReceipt(receipt) => Ok(receipt.clone()),
        other => Err(ClientError::Protocol(format!(
            "{ctx}: expected reply record 21 (DictionaryReceipt) at {label}, got typed reply {}",
            typed_reply_tag(other)
        ))),
    }
}

/// Name the non-dictionary [`QueryRecord`] variant that arrived in a
/// dictionary reply slot (the error must say WHAT showed up, not only that
/// it was "a different kind").
fn record_kind_name(record: &QueryRecord) -> &'static str {
    match record {
        QueryRecord::Direct(_) => "Direct (projected row)",
        QueryRecord::Inserted(_) => "Inserted (write-result row)",
        QueryRecord::IdBytes(_) => "IdBytes (id-keyed row bytes)",
        QueryRecord::TypedReply(_) => "TypedReply",
        QueryRecord::Full(..) => "Full (numeric tag-22 row)",
        QueryRecord::Projection(..) => "Projection (numeric projection row)",
        QueryRecord::Result(..) => "Result (numeric non-map row)",
    }
}

/// Name the non-dictionary [`TypedReplyDto`] tag that arrived in a
/// dictionary reply slot.
fn typed_reply_tag(reply: &TypedReplyDto) -> &'static str {
    match reply {
        TypedReplyDto::ExportStartReceipt(_) => "ExportStartReceipt",
        TypedReplyDto::ExportStatusReceipt(_) => "ExportStatusReceipt",
        TypedReplyDto::ExportCancelReceipt(_) => "ExportCancelReceipt",
        TypedReplyDto::ChangesSinceResponse(_) => "ChangesSinceResponse",
        TypedReplyDto::SchemaMigrationApplyResult(_) => "SchemaMigrationApplyResult",
        TypedReplyDto::SchemaMigrationPlanResult(_) => "SchemaMigrationPlanResult",
        TypedReplyDto::SchemaMigrationStatusResult(_) => "SchemaMigrationStatusResult",
        TypedReplyDto::ListSubscriptions(_) => "ListSubscriptions",
        TypedReplyDto::ListPublications(_) => "ListPublications",
        TypedReplyDto::ListIndexes(_) => "ListIndexes",
        TypedReplyDto::RepoReceipt(_) => "RepoReceipt",
        TypedReplyDto::AccessTree(_) => "AccessTree",
        TypedReplyDto::AccessAck(_) => "AccessAck",
        TypedReplyDto::FunctionValidatorReceipt(_) => "FunctionValidatorReceipt",
        TypedReplyDto::SchemaReceipt(_) => "SchemaReceipt",
        TypedReplyDto::BufferConfig(_) => "BufferConfig",
        TypedReplyDto::SeedRepositoryStatusLive(_) => "SeedRepositoryStatusLive",
        TypedReplyDto::DescribeTable(_) => "DescribeTable",
        TypedReplyDto::ListDirectory(_) => "ListDirectory",
        TypedReplyDto::DictionaryReceipt(_) => "DictionaryReceipt",
        TypedReplyDto::BackupReceipt(_) => "BackupReceipt",

        // `TypedReplyDto` is `#[non_exhaustive]`: unknown payloads are named
        // "Unknown" instead of silently reporting a known family.
        _ => "Unknown",
    }
}

/// Validate that merging `entries` into `fm` keeps the name↔id mapping a
/// BIJECTION before anything is applied. Two failures are typed protocol
/// errors naming both sides: a name already bound to a different id, or an
/// id already bound to a different name — checked against the cache AND
/// within the batch itself so a conflicting batch is refused whole (merge
/// is atomic: validate the whole batch first, then apply).
pub(super) fn validate_bijection(
    fm: &FieldMap,
    entries: &[(u64, String)],
) -> Result<(), ClientError> {
    let mut batch_name: TFxMap<&str, u64> = TFxMap::default();
    let mut batch_id: TFxMap<u64, &str> = TFxMap::default();
    for (id, name) in entries {
        let bound_to_name = fm
            .id_of(name)
            .or_else(|| batch_name.get(name.as_str()).copied());
        if let Some(bound) = bound_to_name {
            if bound != *id {
                return Err(ClientError::Protocol(format!(
                    "interner: name {name:?} is already bound to id {bound}; reply binds it to id {id}"
                )));
            }
        }
        if let Some(bound) = fm.name_of(*id) {
            if bound != *name {
                return Err(ClientError::Protocol(format!(
                    "interner: id {id} is already bound to name {bound:?}; reply binds it to name {name:?}"
                )));
            }
        } else if let Some(bound) = batch_id.get(id) {
            if *bound != name.as_str() {
                return Err(ClientError::Protocol(format!(
                    "interner: id {id} is bound to name {bound:?} and to name {name:?} in one reply"
                )));
            }
        }
        batch_name.insert(name.as_str(), *id);
        batch_id.insert(*id, name.as_str());
    }
    Ok(())
}

/// Expect a kind-60 dump receipt; anything else is a typed protocol error
/// naming the expected kind and what arrived.
pub(super) fn expect_dump_receipt(
    receipt: DictionaryReceipt,
    ctx: &str,
) -> Result<DictionaryDumpReceipt, ClientError> {
    match receipt {
        DictionaryReceipt::Dump(dump) => Ok(dump),
        DictionaryReceipt::Touch(_) => Err(ClientError::Protocol(format!(
            "{ctx}: expected reply record 21 kind 60 (Dump), got kind 61 (Touch)"
        ))),
    }
}

/// Apply a dump receipt to the per-`(db, repo)` [`FieldMap`]
/// (field-id-wire §B.2–§B.3): validate the requested interval and its
/// coverage up to `W`, merge, advance the completeness watermark `W` to the
/// receipt's value.
///
/// For a delta refresh (`since` requested) the reply must not regress below
/// the requested base and every entry must lie inside the requested
/// interval; sparse entries above a hole never lower `W` (a monotonic
/// CAS-max in `set_complete_epoch`). The delivered ids must cover every id
/// in `(since, W]` (or `(0, W]` for a full dump): a reply claiming a
/// watermark beyond its delivered entries is refused whole before any merge.
pub(super) fn apply_dump_to_field_map(
    fm: &FieldMap,
    receipt: &DictionaryDumpReceipt,
    since: Option<u64>,
) -> Result<(), ClientError> {
    if let Some(since) = since {
        if receipt.watermark < since {
            return Err(ClientError::Protocol(format!(
                "interner refresh: reply watermark {} regressed below the requested since {since}",
                receipt.watermark
            )));
        }
        for (id, _) in &receipt.entries {
            if *id <= since {
                return Err(ClientError::Protocol(format!(
                    "interner refresh: entry id {id} outside the requested interval (must exceed since {since})"
                )));
            }
        }
    }
    validate_bijection(fm, &receipt.entries)?;
    validate_interval_coverage(since.unwrap_or(0), receipt.watermark, &receipt.entries)?;
    for (id, name) in &receipt.entries {
        fm.insert_entry(name, *id);
    }
    fm.set_complete_epoch(receipt.watermark);
    Ok(())
}

/// §B.3 interval coverage: a dump/refresh claiming completeness watermark `W`
/// must deliver every id in `(base, W]` — `base` is the requested `since` for
/// a delta refresh and 0 for a full dump. Sparse entries above `W` (above a
/// hole) are legal and do not advance `W`; any hole at or below `W` is
/// refused before the merge so completeness never runs ahead of the
/// delivered dictionary.
fn validate_interval_coverage(
    base: u64,
    watermark: u64,
    entries: &[(u64, String)],
) -> Result<(), ClientError> {
    let span = watermark.saturating_sub(base);
    if span == 0 {
        return Ok(());
    }
    let mut covered: BTreeSet<u64> = BTreeSet::new();
    for (id, _) in entries {
        if *id > base && *id <= watermark {
            covered.insert(*id);
        }
    }
    if covered.len() as u64 == span {
        return Ok(());
    }
    // Bounded scan: each visited id is either covered (at most
    // `entries.len()` distinct ids) or missing (at most 3 collected), so a
    // refusal never iterates across a claimed future watermark.
    let mut missing = Vec::new();
    for cursor in (base + 1)..=watermark {
        if missing.len() == 3 {
            break;
        }
        if !covered.contains(&cursor) {
            missing.push(cursor);
        }
    }
    Err(ClientError::Protocol(format!(
        "interner dump: reply ids do not cover the interval ({base}, watermark {watermark}]: missing ids {missing:?}"
    )))
}

/// Apply a validated op-61 touch reply to both caches under the cached
/// dictionary entry's incarnation fence (§B.7): the delivered-dictionary
/// mirror and the registry [`FieldMap`] are
/// updated in the same atomic entry step, so a replacement (dump, refresh or
/// fresh authorization with a new Inc) that raced the roundtrip is never
/// populated by the stale reply. On a moved fence nothing is cached and the
/// touch is refused.
pub(super) fn apply_touched_pairs(
    fm: &FieldMap,
    dictionary_cache: &DictionaryCache,
    db: &str,
    repo: &str,
    fence: [u8; 16],
    pairs: &[(u64, String)],
    observed_high: u64,
) -> Result<(), ClientError> {
    if dictionary_cache.merge_touch(db, repo, fence, pairs, observed_high, fm) {
        return Ok(());
    }
    Err(ClientError::Protocol(format!(
        "interner_touch: cached dictionary incarnation moved off fence {fence:?} during the touch; reply not cached"
    )))
}
