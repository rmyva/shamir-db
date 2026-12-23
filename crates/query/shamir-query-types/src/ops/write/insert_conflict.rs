//! `InsertOp.on_conflict` — atomic get-or-create configuration.

use serde::{Deserialize, Serialize};

use crate::read::IdPath;

/// Conflict handling for [`InsertOp`](crate::write::InsertOp).
///
/// `target` names the columns of a unique index (or a declarative unique
/// field) of the target table; `action` says what to do when a row with the
/// same target values already exists. JSON shape:
/// `"on_conflict": {"target": [[1]], "action": "select"}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InsertConflict {
    /// Unique-index columns this conflict clause is keyed on. Must be
    /// non-empty, duplicate-free, and exactly match a unique index or a
    /// unique schema field of the table.
    #[serde(
        serialize_with = "serialize_targets",
        deserialize_with = "deserialize_targets"
    )]
    pub target: Vec<IdPath>,

    /// What to do when a row with the same target values already exists.
    pub action: ConflictAction,
}

fn deserialize_targets<'de, D>(deserializer: D) -> Result<Vec<IdPath>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let targets = Vec::<IdPath>::deserialize(deserializer)?;
    validate_targets(&targets).map_err(serde::de::Error::custom)?;
    Ok(targets)
}

fn serialize_targets<S>(targets: &Vec<IdPath>, serializer: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    validate_targets(targets).map_err(serde::ser::Error::custom)?;
    targets.serialize(serializer)
}

fn validate_targets(targets: &[IdPath]) -> Result<(), &'static str> {
    let mut seen = std::collections::BTreeSet::new();
    if targets.is_empty()
        || targets
            .iter()
            .any(|path| path.segments().len() != 1 || !seen.insert(path.segments()[0]))
    {
        return Err("conflict targets must be nonempty, distinct one-segment paths");
    }
    Ok(())
}

/// What to do on a unique-key conflict during insert.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConflictAction {
    /// Return the existing row instead of inserting a new one (atomic
    /// get-or-create).
    Select,
}
