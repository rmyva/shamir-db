//! Which vector a row may bring to a vector index.

use shamir_index_core::backend::IndexError;
use shamir_storage::error::DbError;
use shamir_types::core::interner::InternerKey;
use shamir_types::record_view::RecordRef;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;
use std::sync::atomic::{AtomicU64, Ordering};

/// What a row holds at the indexed field.
#[derive(Debug, Clone, PartialEq)]
pub enum RowVector {
    /// No field, or null.
    Absent,
    Admitted(Vec<f32>),
    /// Why the value cannot enter the index.
    Refused(String),
}

/// The one rule: `dim` coordinates, each finite as `f32`.
pub fn check_vector(vector: &[f32], dim: u32) -> Result<(), String> {
    if vector.len() != dim as usize {
        return Err(format!("a list of {} numbers", vector.len()));
    }
    match vector.iter().position(|c| !c.is_finite()) {
        Some(at) => Err(format!("coordinate {at} is not a finite f32")),
        None => Ok(()),
    }
}

/// Read the field at `path` of `rec` and apply [`check_vector`].
pub fn row_vector<R>(rec: &R, path: &[InternerKey], dim: u32) -> RowVector
where
    R: RecordRef + ?Sized,
{
    if rec.is_null_at(path) {
        return RowVector::Absent;
    }
    let seq = match rec.materialize_at(path) {
        Some(InnerValue::List(items)) => items,
        Some(InnerValue::Set(items)) => items.into_iter().collect(),
        _ => return RowVector::Refused("a value that is not a list of numbers".into()),
    };
    let mut vector = Vec::with_capacity(dim as usize);
    for item in seq.iter() {
        match item {
            InnerValue::F64(f) => vector.push(*f as f32),
            InnerValue::Int(n) => vector.push(*n as f32),
            _ => return RowVector::Refused("a value that is not a list of numbers".into()),
        }
    }
    match check_vector(&vector, dim) {
        Ok(()) => RowVector::Admitted(vector),
        Err(found) => RowVector::Refused(found),
    }
}

/// Separate the vectors [`check_vector`] admits from the rids of the others.
pub fn split_admissible(
    vecs: &[(RecordId, Vec<f32>)],
    dim: u32,
) -> (Vec<(RecordId, Vec<f32>)>, Vec<RecordId>) {
    let mut admitted = Vec::with_capacity(vecs.len());
    let mut refused = Vec::new();
    for (rid, vector) in vecs {
        match check_vector(vector, dim) {
            Ok(()) => admitted.push((*rid, vector.clone())),
            Err(_) => refused.push(*rid),
        }
    }
    (admitted, refused)
}

/// A stored row's vector; a refused one is left out, counted in `skipped`.
pub fn stored_vector(
    rec: &dyn RecordRef,
    path: &[InternerKey],
    dim: u32,
    index: &str,
    skipped: &AtomicU64,
) -> Option<Vec<f32>> {
    match row_vector(rec, path, dim) {
        RowVector::Admitted(vector) => Some(vector),
        RowVector::Absent => None,
        RowVector::Refused(found) => {
            let n = skipped.fetch_add(1, Ordering::Relaxed) + 1;
            if n.is_power_of_two() {
                log::warn!("vector index {index}: {n} stored row(s) left out, last holds {found}");
            }
            None
        }
    }
}

/// Refuse a row about to be written whose vector cannot enter the index.
pub fn refuse_bad_vector(
    rec: &dyn RecordRef,
    path: &[InternerKey],
    dim: u32,
    index: &str,
) -> Result<(), IndexError> {
    match row_vector(rec, path, dim) {
        RowVector::Refused(found) => Err(IndexError::Db(Box::new(DbError::Validation(format!(
            "vector index '{index}' takes a list of {dim} finite numbers, found {found}"
        ))))),
        _ => Ok(()),
    }
}
