//! ORDER BY target preparation: path spellings resolved once per sort or
//! heap instead of per row, and per-row sort-key resolution.

use super::{
    FieldTarget, IdPath, Interner, OrderByItem, QueryValue, QvPreResolvedKeys, QvSortKey,
    StoredKeys, TMap,
};

fn get_query_value_field<'a>(
    value: &'a QueryValue,
    spellings: &[String],
) -> Option<&'a QueryValue> {
    let mut current = value;
    for part in spellings {
        match current {
            QueryValue::Map(m) => {
                current = m.get(part.as_str())?;
            }
            _ => return None,
        }
    }
    Some(current)
}

/// Presentation spellings of one ORDER BY item, resolved once per sort or
/// heap instead of per row. `Source` items carry the presentation spellings
/// of their path (`None` where a segment has no registered spelling — the
/// row then answers absent); `Output` items carry their derived label;
/// the record-identity target and a missing label resolve to absent.
pub(super) enum PreparedTarget<'a> {
    Source(Option<Vec<String>>),
    Output(&'a str),
    Absent,
}

pub(super) fn prepare_order_targets<'a>(
    items: &'a [OrderByItem],
    interner: &Interner,
    overlay: Option<&shamir_collections::TFxMap<u64, String>>,
    slot_keys: &'a TMap<u64, String>,
) -> Vec<PreparedTarget<'a>> {
    items
        .iter()
        .map(|item| match &item.field {
            FieldTarget::Source(path) => {
                PreparedTarget::Source(id_path_spellings(interner, overlay, path))
            }
            FieldTarget::Output(slot) => match slot_keys.get(&slot.0) {
                Some(label) => PreparedTarget::Output(label.as_str()),
                None => PreparedTarget::Absent,
            },
            FieldTarget::RecordIdentity => PreparedTarget::Absent,
        })
        .collect()
}

/// One ORDER BY target against a projected row, by prepared spellings.
fn resolve_prepared_target<'a>(
    record: &'a QueryValue,
    target: &PreparedTarget<'_>,
) -> Option<&'a QueryValue> {
    match target {
        PreparedTarget::Source(spellings) => get_query_value_field(record, spellings.as_ref()?),
        PreparedTarget::Output(label) => match record {
            QueryValue::Map(map) => map.get(*label),
            _ => None,
        },
        PreparedTarget::Absent => None,
    }
}

/// Presentation spellings of a path (registered interner lookups only).
/// Overlay-only field ids (`>= OVERLAY_ID_BASE`) resolve through the
/// transaction overlay snapshot, never through the base interner.
fn id_path_spellings(
    interner: &Interner,
    overlay: Option<&shamir_collections::TFxMap<u64, String>>,
    path: &IdPath,
) -> Option<Vec<String>> {
    path.segments()
        .iter()
        .map(|&id| {
            if id.get() >= shamir_tx::OVERLAY_ID_BASE {
                overlay.and_then(|o| o.get(&id.get()).cloned())
            } else {
                interner
                    .get_str(&shamir_types::core::interner::InternerKey::new(id.get()))
                    .map(|spelling| spelling.to_string())
            }
        })
        .collect()
}

/// Resolve all ORDER BY keys of one record from prepared targets; a stored
/// key wins over the projection, an absent stored value falls back to it.
/// `stored_key` yields the owned stored key at a position: the borrowing
/// path clones it, `TopKHeap::push_stored` takes it out of the owned row.
pub(super) fn resolve_qv_order_keys(
    record: &QueryValue,
    prepared: &[PreparedTarget<'_>],
    stored: Option<&StoredKeys>,
) -> QvPreResolvedKeys {
    prepared
        .iter()
        .enumerate()
        .map(|(at, target)| {
            stored
                .and_then(|keys| keys.0.get(at))
                .and_then(Option::as_ref)
                .cloned()
                .unwrap_or_else(|| sort_key_of(record, target))
        })
        .collect()
}

/// [`resolve_qv_order_keys`] of an owned stored row, taking its keys out.
pub(super) fn resolve_qv_order_keys_moving(
    record: &QueryValue,
    prepared: &[PreparedTarget<'_>],
    mut stored: Option<&mut StoredKeys>,
) -> QvPreResolvedKeys {
    prepared
        .iter()
        .enumerate()
        .map(|(at, target)| {
            stored
                .as_mut()
                .and_then(|keys| keys.0.get_mut(at))
                .and_then(Option::take)
                .unwrap_or_else(|| sort_key_of(record, target))
        })
        .collect()
}

#[inline]
fn sort_key_of(record: &QueryValue, target: &PreparedTarget<'_>) -> QvSortKey {
    resolve_prepared_target(record, target).map_or(QvSortKey::Null, QvSortKey::from_query_value)
}
