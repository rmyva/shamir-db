//! Client-side field dictionary: textual spelling → published [`FieldId`].
//!
//! The wire (FK1) carries `FieldId`/`IdPath`/`FieldTarget` only. Public
//! builders keep the ergonomic textual field-name API, but every textual
//! path is lowered through a [`FieldResolver`] scope at construction time.
//!
//! Lowering is **local and explicit**: [`LocalFieldDictionary`] is filled
//! from an explicit dictionary dump (`refresh`) or per-spelling touch
//! (`touch`) — typically the reply of BatchOps 60/61 driven by the client
//! SDK. Pure builders never allocate, mint, or fetch a field ID: an unknown
//! spelling is a typed refusal ([`DictError::UnknownField`]), never a
//! network call. No network I/O exists in this crate.

use std::collections::BTreeMap;
use std::rc::Rc;

use shamir_query_types::read::{FieldId, FieldTarget, IdPath};

use super::dict::{snapshot::DictionarySnapshot, FieldNames};
use crate::val::IntoFieldPath;

/// Failure to lower a textual field spelling to a published [`FieldId`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DictError {
    /// The spelling is not in the current dictionary snapshot. The caller
    /// must run an explicit refresh/touch (BatchOps 60/61) and retry
    /// lowering once; builders never touch implicitly.
    UnknownField(String),
    /// A supplied ID is zero or the resolved path would be empty.
    InvalidFieldId(u64),
    /// The same ID is already bound to a different spelling (FK1 §A: `F`
    /// is one side of a bijection).
    DuplicateId(u64),
    /// The same spelling appears twice in one snapshot with different IDs.
    ConflictingMapping(String),
    /// A returned row key has no spelling in the dictionary.
    UnknownFieldId(u64),
    /// A projection output slot has no caller-supplied label.
    UnknownOutputSlot(u64),
    /// The value is an executable/reactive node, not a literal named value.
    NotNamedValue(&'static str),
    /// A snapshot Inc differs from the incarnation already held.
    IncMismatch,
    /// A refresh snapshot would move the watermark backwards (FK1 §B.3).
    WatermarkRegression,
}

impl core::fmt::Display for DictError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            DictError::UnknownField(name) => {
                write!(f, "unknown field spelling {name:?}: refresh the dictionary (batch ops 60/61) and retry; builders never allocate implicitly")
            }
            DictError::InvalidFieldId(id) => write!(f, "field id must be nonzero, got {id}"),
            DictError::DuplicateId(id) => {
                write!(f, "field id {id} is already bound to a different spelling")
            }
            DictError::ConflictingMapping(name) => {
                write!(f, "spelling {name:?} appears twice with conflicting IDs")
            }
            DictError::UnknownFieldId(id) => write!(
                f,
                "unknown row field id {id}: refresh the producing repo dictionary and retry"
            ),
            DictError::UnknownOutputSlot(slot) => {
                write!(f, "output slot {slot} has no supplied label")
            }
            DictError::NotNamedValue(kind) => write!(f, "value of kind {kind} has no named form"),
            DictError::IncMismatch => {
                write!(f, "snapshot incarnation differs from the held dictionary")
            }
            DictError::WatermarkRegression => {
                write!(f, "snapshot watermark would move backwards")
            }
        }
    }
}

impl std::error::Error for DictError {}

/// Local view of one repo's published field dictionary.
///
/// Populated **explicitly** from a dictionary dump (BatchOp 60 reply, pairs
/// `[(FieldId, name)]`) via [`FieldResolver::refresh`], or from a touch
/// (BatchOp 61 reply, `(name, FieldId)` in request order) via
/// [`LocalFieldDictionary::touch`]. Sparse entries above a watermark gap are
/// fine; completeness is the caller's concern, exactly as in §B of the
/// FK1 design.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LocalFieldDictionary {
    name_to_id: BTreeMap<String, FieldId>,
    id_to_name: BTreeMap<FieldId, String>,
    inc: Option<[u8; 16]>,
    watermark: u64,
}

impl LocalFieldDictionary {
    /// An empty dictionary (no spellings registered yet).
    pub fn new() -> Self {
        Self::default()
    }

    /// Build from dump pairs `[(name, FieldId)]` (idempotent merge).
    pub fn from_pairs<'a>(
        pairs: impl IntoIterator<Item = (&'a str, FieldId)>,
    ) -> Result<Self, DictError> {
        let mut dict = Self::new();
        dict.refresh(pairs)?;
        Ok(dict)
    }

    /// Apply a full or delta dump: replace/insert every pair. Explicit
    /// refresh step — never called by a builder internally. Bijection is
    /// enforced: an ID bound to two spellings is refused.
    pub fn refresh<'a>(
        &mut self,
        pairs: impl IntoIterator<Item = (&'a str, FieldId)>,
    ) -> Result<(), DictError> {
        for (name, id) in pairs {
            if id.get() == 0 {
                return Err(DictError::InvalidFieldId(0));
            }
            self.bind(name, id)?;
        }
        Ok(())
    }

    /// Apply one touched spelling from a BatchOp-61 reply. Explicit
    /// registration step; sparse, never raises any watermark here.
    pub fn touch(&mut self, name: &str, id: FieldId) -> Result<(), DictError> {
        if id.get() == 0 {
            return Err(DictError::InvalidFieldId(0));
        }
        self.bind(name, id)
    }

    /// Insert one checked pair, keeping both directions in bijection.
    fn bind(&mut self, name: &str, id: FieldId) -> Result<(), DictError> {
        if let Some(existing) = self.id_to_name.get(&id) {
            if existing != name {
                return Err(DictError::DuplicateId(id.get()));
            }
        }
        if let Some(old) = self.name_to_id.get(name) {
            if *old != id {
                self.id_to_name.remove(old);
            }
        }
        self.name_to_id.insert(name.to_owned(), id);
        self.id_to_name.insert(id, name.to_owned());
        Ok(())
    }

    /// Reverse lookup: the spelling of a published ID (FK1 §A). The missing
    /// spelling of a returned row key is [`DictError::UnknownFieldId`] at
    /// the typed helpers, not a silent number.
    pub fn name(&self, id: FieldId) -> Option<&str> {
        self.id_to_name.get(&id).map(String::as_str)
    }

    /// The reverse (ID → spelling) view of this dictionary.
    pub fn reverse(&self) -> FieldNames {
        FieldNames {
            id_to_name: self.id_to_name.clone(),
        }
    }

    /// The dictionary incarnation this snapshot was taken from, once known.
    pub fn incarnation(&self) -> Option<[u8; 16]> {
        self.inc
    }

    /// The largest contiguous watermark this dictionary was refreshed to.
    pub fn watermark(&self) -> u64 {
        self.watermark
    }

    /// Apply a decoded dump/refresh snapshot ([`DictionarySnapshot`]). The
    /// whole snapshot is validated as a bijection before any mutation; a
    /// refresh under a held Inc may not move the watermark backwards.
    pub fn apply_snapshot(&mut self, snapshot: &DictionarySnapshot) -> Result<(), DictError> {
        if let Some(current) = self.inc {
            if current != snapshot.inc {
                return Err(DictError::IncMismatch);
            }
            if snapshot.watermark < self.watermark {
                return Err(DictError::WatermarkRegression);
            }
        }
        let mut seen_ids = BTreeMap::<FieldId, &str>::new();
        for (id, name) in &snapshot.pairs {
            let id = FieldId::new(*id).ok_or(DictError::InvalidFieldId(0))?;
            if let Some(existing) = seen_ids.get(&id) {
                if *existing != name.as_str() {
                    return Err(DictError::DuplicateId(id.get()));
                }
            }
            if let Some(existing) = self.name_to_id.get(name.as_str()) {
                if *existing != id {
                    return Err(DictError::ConflictingMapping(name.clone()));
                }
            }
            seen_ids.insert(id, name.as_str());
        }
        for (id, name) in &snapshot.pairs {
            let id = FieldId::new(*id).ok_or(DictError::InvalidFieldId(0))?;
            self.bind(name, id)?;
        }
        self.inc = Some(snapshot.inc);
        self.watermark = self.watermark.max(snapshot.watermark);
        Ok(())
    }

    /// Build a dictionary from a decoded dump snapshot.
    pub fn from_snapshot(snapshot: DictionarySnapshot) -> Result<Self, DictError> {
        let mut dict = Self::new();
        dict.apply_snapshot(&snapshot)?;
        Ok(dict)
    }

    /// Number of known spellings.
    pub fn len(&self) -> usize {
        self.name_to_id.len()
    }

    /// True when no spelling is known (lowering will refuse everything).
    pub fn is_empty(&self) -> bool {
        self.name_to_id.is_empty()
    }
}

/// Anything that can lower a textual field spelling to a published
/// [`FieldId`] in its repo scope.
///
/// Implementors: [`LocalFieldDictionary`], or the SDK's per-repo interner
/// cache wrapper. Lookup only — no allocation, no network, no hashing
/// fallback: a miss is [`DictError::UnknownField`].
pub trait FieldResolver {
    /// Resolve one spelling.
    fn field(&self, name: &str) -> Result<FieldId, DictError>;
}

/// Plain delegation: lets an `Rc<dyn FieldResolver>` scope be used anywhere a
/// `FieldResolver` implementor is expected (FK1: macro users may supply the
/// owned `Rc` instead of a `&dict` borrow).
impl FieldResolver for Rc<dyn FieldResolver> {
    fn field(&self, name: &str) -> Result<FieldId, DictError> {
        (**self).field(name)
    }
}

impl FieldResolver for LocalFieldDictionary {
    fn field(&self, name: &str) -> Result<FieldId, DictError> {
        self.name_to_id
            .get(name)
            .copied()
            .ok_or_else(|| DictError::UnknownField(name.to_owned()))
    }
}

/// Resolve each textual segment to an `IdPath` (root → leaf, nonempty).
pub fn id_path(scope: &dyn FieldResolver, path: impl IntoFieldPath) -> Result<IdPath, DictError> {
    let segments: Vec<String> = path.into_field_path();
    debug_assert!(!segments.is_empty(), "field path must not be empty");
    let mut ids = Vec::with_capacity(segments.len());
    for segment in &segments {
        ids.push(scope.field(segment)?);
    }
    // `into_field_path` implementations always yield at least one segment,
    // but refuse rather than construct an empty path if that invariant
    // is ever broken.
    IdPath::new(ids).ok_or(DictError::UnknownField(String::new()))
}

/// Resolve a textual path to a source [`FieldTarget`].
pub fn field_target(
    scope: &dyn FieldResolver,
    path: impl IntoFieldPath,
) -> Result<FieldTarget, DictError> {
    id_path(scope, path).map(FieldTarget::Source)
}

/// Resolve a single-segment textual field to a one-segment `IdPath`
/// (RETURNING projections, conflict targets: no dotted traversal).
pub fn single_segment(
    scope: &dyn FieldResolver,
    field: impl IntoFieldPath,
) -> Result<IdPath, DictError> {
    let segments: Vec<String> = field.into_field_path();
    if segments.len() != 1 {
        return Err(DictError::UnknownField(segments.join(".")));
    }
    id_path(scope, segments)
}
