//! What one change is delivered as: the record, read through the shared decode
//! cache, and the payload, shared by the `records` and `keys` subscribers that
//! would build the same bytes.

use std::sync::{Arc, OnceLock};

use shamir_db::access::Actor;
use shamir_db::engine::table::InternerReadView;
use shamir_db::types::value::QueryValue;
use shamir_db::ShamirDb;
use shamir_query_types::batch::BatchLimits;
use shamir_query_types::subscribe::deliver_mode::DeliverMode;
use shamir_query_types::subscription_wire::SubscriptionWireError;
use shamir_tx::changefeed::RecordChange;
use shamir_tx::ChangeOp;

use super::push::make_deliver_data;
use crate::subscriptions::core::dictionary_watch::DictionaryWatch;
use crate::subscriptions::decode_cache::{cache_get, cache_insert, CachedBytes, CachedRecordBytes};
use crate::subscriptions::deliver_cache::{deliver_cache_get, deliver_cache_insert};
use crate::subscriptions::filter_eval::bytes_to_arc;

/// One change of a journal event and where to read it.
pub(crate) struct ChangeAt<'a> {
    pub db: &'a ShamirDb,
    pub db_name: &'a str,
    pub repo: &'a str,
    /// The instance of `repo` the shared caches are keyed by; `None` shares
    /// nothing.
    pub repo_instance: Option<u64>,
    pub change: &'a RecordChange,
    pub commit_version: u64,
    pub change_idx: usize,
}

/// The record bytes of a put with the dictionary that reads them. Shared by all
/// subscribers: a change is looked up once, and no `InnerValue` is built.
pub(crate) async fn decoded_record(at: &ChangeAt<'_>, watch: &DictionaryWatch) -> CachedBytes {
    static NONE: OnceLock<CachedBytes> = OnceLock::new();
    let none = || Arc::clone(NONE.get_or_init(|| Arc::new(None)));
    let (ChangeOp::Put, Some(bytes)) = (&at.change.op, at.change.value.as_deref()) else {
        return none();
    };
    if let Some(cached) = at
        .repo_instance
        .and_then(|id| cache_get(id, at.commit_version, at.change_idx))
    {
        return cached;
    }
    // A table dropped since wrote with the dictionary of its repository.
    let interner = at
        .db
        .get_table_interner_read_view(at.db_name, at.repo, &at.change.table)
        .await
        .or_else(|| watch.interner_of(at.repo));
    let Some(interner) = interner else {
        // Not cached: a failure here is not a property of the change.
        return none();
    };
    let entry = Some((bytes_to_arc(bytes), interner));
    match at.repo_instance {
        Some(id) => cache_insert(id, at.commit_version, at.change_idx, entry),
        None => Arc::new(entry),
    }
}

/// What the payload of one change depends on for one subscriber.
pub(crate) struct ChangeDelivery<'a> {
    pub at: ChangeAt<'a>,
    pub deliver: &'a DeliverMode,
    pub actor: &'a Actor,
    pub record: Option<&'a CachedRecordBytes>,
    pub source_ordinal: u64,
    /// The subscription asked for table incarnations.
    pub incarnations: bool,
    /// The incarnation the change was written under.
    pub written: Option<[u8; 16]>,
    pub query_limits: &'a BatchLimits,
}

/// The delivery payload. `records` and `keys` payloads are shared; a reactive
/// batch or call runs per subscriber.
pub(crate) async fn change_payload(
    delivery: ChangeDelivery<'_>,
) -> Result<Arc<Vec<u8>>, SubscriptionWireError> {
    let ChangeDelivery {
        at,
        deliver,
        actor,
        record,
        source_ordinal,
        incarnations,
        written,
        query_limits,
    } = delivery;
    // Bit 1: the payload names the table incarnation.
    let mode = match deliver {
        DeliverMode::Records => Some(0u8),
        DeliverMode::Keys => Some(1u8),
        DeliverMode::Batch(_) | DeliverMode::Call(_) => None,
    }
    .map(|mode| mode | (u8::from(incarnations) << 1));
    let shared = mode.zip(at.repo_instance);
    if let Some((mode, id)) = shared {
        if let Some(cached) =
            deliver_cache_get(id, at.commit_version, at.change_idx, mode, source_ordinal)
        {
            return Ok(cached);
        }
    }
    // Only `records` reads the value, so only it de-interns the record.
    let records = matches!(deliver, DeliverMode::Records);
    let value_qv: Option<QueryValue> = record
        .filter(|_| records)
        .and_then(|(bytes, interner)| record_value(bytes, interner));
    // The `DVal` payload conversion (report 451 §2) needs the interner to
    // resolve record map keys to canonical `FieldId`s.
    let interner: Option<&InternerReadView> = record
        .filter(|_| mode.is_some())
        .map(|(_, interner)| interner.as_ref());
    // An encoding failure is a delivery failure: nothing is cached for it.
    let built = make_deliver_data(
        deliver,
        at.db,
        at.db_name,
        at.repo,
        actor,
        at.change,
        value_qv.as_ref(),
        interner,
        at.commit_version,
        source_ordinal,
        written.filter(|_| incarnations),
        query_limits,
    )
    .await?;
    // A put whose record could not be read is not what others should get.
    let lacks_value = records && at.change.value.is_some() && record.is_none();
    Ok(match shared {
        Some((mode, id)) if !lacks_value => deliver_cache_insert(
            id,
            at.commit_version,
            at.change_idx,
            mode,
            source_ordinal,
            built,
        ),
        _ => Arc::new(built),
    })
}

/// The record as a `QueryValue`, through the read view's engine-side decoder
/// (zero-copy `RecordView` lens first; full `InnerValue` decode fallback for
/// bare-scalar / non-map records).
fn record_value(bytes: &[u8], interner: &InternerReadView) -> Option<QueryValue> {
    match interner.record_bytes_to_query_value(bytes) {
        Ok(value) => value,
        Err(error) => {
            tracing::warn!(%error, "subscription delivery: failed to de-intern record bytes");
            None
        }
    }
}
