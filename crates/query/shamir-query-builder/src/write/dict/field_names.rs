//! Reverse dictionary view: published [`FieldId`] → textual spelling
//! (FKD1 lane 1, extension 1). Bijective by construction: it is built
//! from [`LocalFieldDictionary`], whose writes enforce one ID ↔ one name.

use std::collections::BTreeMap;

use shamir_query_types::read::FieldId;

use crate::write::DictError;

/// Reverse (ID → spelling) view of one repo's dictionary, for response
/// decode and named in-process rows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FieldNames {
    pub(in crate::write) id_to_name: BTreeMap<FieldId, String>,
}

impl FieldNames {
    /// An empty reverse view.
    pub fn new() -> Self {
        Self::default()
    }

    /// Build from dump pairs `[(FieldId, name)]`; bijection is enforced
    /// (ID 0 and duplicate IDs refused).
    pub fn from_pairs<'a>(
        pairs: impl IntoIterator<Item = (FieldId, &'a str)>,
    ) -> Result<Self, DictError> {
        let mut view = Self::new();
        for (id, name) in pairs {
            if id.get() == 0 {
                return Err(DictError::InvalidFieldId(0));
            }
            if let Some(existing) = view.id_to_name.get(&id) {
                if existing != name {
                    return Err(DictError::DuplicateId(id.get()));
                }
                continue;
            }
            view.id_to_name.insert(id, name.to_owned());
        }
        Ok(view)
    }

    /// The spelling of a published ID.
    pub fn name(&self, id: FieldId) -> Option<&str> {
        self.id_to_name.get(&id).map(String::as_str)
    }

    /// Forward convenience lookup (same answer as the owning dictionary).
    pub fn field(&self, name: &str) -> Option<FieldId> {
        self.id_to_name
            .iter()
            .find(|(_, existing)| existing.as_str() == name)
            .map(|(id, _)| *id)
    }

    /// All pairs, sorted by ID.
    pub fn pairs(&self) -> impl Iterator<Item = (FieldId, &str)> {
        self.id_to_name
            .iter()
            .map(|(id, name)| (*id, name.as_str()))
    }

    /// Number of known IDs.
    pub fn len(&self) -> usize {
        self.id_to_name.len()
    }

    /// True when no spelling is known.
    pub fn is_empty(&self) -> bool {
        self.id_to_name.is_empty()
    }
}
