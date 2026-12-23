//! Builder-side per-repo dictionary scope (FK1-D §4): wraps a
//! [`LocalFieldDictionary`] delivered from the client SDK's
//! authorization-delivered dictionary cache, plus the repo/Inc scope-table
//! projection and the op-61 touch-retry lowering helper (FK1-D §2).

use std::rc::Rc;

use shamir_query_types::read::{FieldId, ScopeTable};

use crate::write::field_dictionary::{DictError, FieldResolver, LocalFieldDictionary};

/// A touch hook: the client's op-61 `interner_touch` roundtrip. Builders
/// never touch implicitly — a hook must be supplied explicitly (test/SDK
/// override point).
pub trait DictionaryTouch {
    /// Register `names` against the server's interner; returns the
    /// `(name, FieldId)` mappings in reply order.
    fn touch(&self, names: &[String]) -> Result<Vec<(String, FieldId)>, DictError>;
}

/// One repo's delivered dictionary as a builder scope: lowers textual
/// spellings via the inner [`LocalFieldDictionary`] and projects the exact
/// `[repo, Inc]` scope table for the batch wire (never a placeholder).
///
/// Builder terminals that yield a bare wire value refuse it: register through
/// a `Batch::try_*` entry, which declares the table.
pub struct RepoDictionaryScope {
    dict: LocalFieldDictionary,
    repo: String,
    incarnation: [u8; 16],
    touch: Option<Rc<dyn DictionaryTouch>>,
}

impl std::fmt::Debug for RepoDictionaryScope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RepoDictionaryScope")
            .field("repo", &self.repo)
            .field("incarnation", &self.incarnation)
            .field("watermark", &self.dict.watermark())
            .finish_non_exhaustive()
    }
}

impl RepoDictionaryScope {
    /// Build from a delivered snapshot's `(id, spelling)` entries
    /// (FK1-D §4). Invalid ids are refused per [`LocalFieldDictionary`]
    /// semantics — the bijection is preserved.
    pub fn from_entries<S: AsRef<str>>(
        repo: &str,
        incarnation: [u8; 16],
        entries: &[(u64, S)],
    ) -> Result<Self, DictError> {
        let mut dict = LocalFieldDictionary::new();
        let mut pairs = Vec::with_capacity(entries.len());
        for (id, name) in entries {
            pairs.push((
                name.as_ref(),
                FieldId::new(*id).ok_or(DictError::InvalidFieldId(0))?,
            ));
        }
        dict.refresh(pairs)?;
        Ok(RepoDictionaryScope {
            dict,
            repo: repo.to_owned(),
            incarnation,
            touch: None,
        })
    }

    /// Build from already-typed `(spelling, FieldId)` pairs.
    pub fn from_pairs(
        repo: &str,
        incarnation: [u8; 16],
        pairs: impl IntoIterator<Item = (String, FieldId)>,
    ) -> Result<Self, DictError> {
        let mut dict = LocalFieldDictionary::new();
        let owned: Vec<(String, FieldId)> = pairs.into_iter().collect();
        let borrowed: Vec<(&str, FieldId)> =
            owned.iter().map(|(n, id)| (n.as_str(), *id)).collect();
        dict.refresh(borrowed)?;
        Ok(RepoDictionaryScope {
            dict,
            repo: repo.to_owned(),
            incarnation,
            touch: None,
        })
    }

    /// The repo this scope lowers against.
    pub fn repo(&self) -> &str {
        &self.repo
    }

    /// The dictionary incarnation this scope was built from (never a
    /// placeholder: it is the server-issued Inc from the snapshot).
    pub fn incarnation(&self) -> [u8; 16] {
        self.incarnation
    }

    /// The largest contiguous watermark the inner dictionary was refreshed
    /// to (0 for a touch-built scope).
    pub fn watermark(&self) -> u64 {
        self.dict.watermark()
    }

    /// The inner dictionary (for reads/inspection).
    pub fn inner(&self) -> &LocalFieldDictionary {
        &self.dict
    }

    /// The scope table for the batch wire (FK1-D §B.6): exactly one
    /// `[repo, Inc]` entry for THIS repo — never empty, never a placeholder.
    pub fn scope_tables(&self) -> Vec<ScopeTable> {
        vec![ScopeTable {
            repo: self.repo.clone(),
            incarnation: self.incarnation.to_vec(),
        }]
    }

    /// The spellings from `names` not yet resolvable (deduplicated,
    /// order-preserving) — the candidate set for one op-61 touch.
    pub fn missing<'a, I: IntoIterator<Item = &'a str>>(&self, names: I) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for name in names {
            if seen.insert(name) && self.dict.field(name).is_err() {
                out.push(name.to_owned());
            }
        }
        out
    }

    /// Apply one touch reply (`(name, FieldId)` pairs). Sparse: never
    /// raises any watermark (FK1-D §2).
    pub fn apply_touch(&mut self, pairs: &[(String, FieldId)]) -> Result<(), DictError> {
        for (name, id) in pairs {
            self.dict.touch(name, *id)?;
        }
        Ok(())
    }

    /// Install the touch hook (test/SDK override): the op-61 touch the
    /// retry helper calls. Builders never touch implicitly without one.
    pub fn set_touch(&mut self, hook: Rc<dyn DictionaryTouch>) {
        self.touch = Some(hook);
    }

    /// Names from `names` still unresolved after a touch reply — the
    /// fail-closed set for the "second miss" rule.
    pub fn missing_after_touch(&self, names: &[String]) -> Vec<String> {
        self.missing(names.iter().map(String::as_str))
    }
}

impl FieldResolver for RepoDictionaryScope {
    fn field(&self, name: &str) -> Result<FieldId, DictError> {
        self.dict.field(name)
    }

    fn scope_tables(&self) -> Vec<ScopeTable> {
        RepoDictionaryScope::scope_tables(self)
    }
}

/// FK1-D §2: lower once; on [`DictError::UnknownField`] collect the missing
/// spellings, touch via op 61 through `hook` ONCE, retry lowering once; a
/// second miss fails closed (no retry loop, no placeholder scopes ever
/// sent). Any non-`UnknownField` error propagates immediately without a
/// touch. The hook is the op-61 touch (client `touch_fields`); builders
/// never touch implicitly without a hook.
///
/// When `names` is empty, the touch candidate set is just the unknown
/// spelling reported by the error.
///
/// `build` gets the repo scope itself: to lower a wire op in it, wrap the
/// scope in [`Detached`](crate::dict::Detached) and declare the repo.
pub fn lower_with_touch_retry<T>(
    scope: &mut RepoDictionaryScope,
    names: &[&str],
    hook: &dyn DictionaryTouch,
    build: impl Fn(&dyn FieldResolver) -> Result<T, DictError>,
) -> Result<T, DictError> {
    match build(scope) {
        Ok(value) => Ok(value),
        Err(DictError::UnknownField(unknown)) => {
            let mut missing = scope.missing(names.iter().copied());
            if missing.is_empty() || (scope.field(&unknown).is_err() && !missing.contains(&unknown))
            {
                missing.push(unknown);
            }
            let pairs = hook.touch(&missing)?;
            scope.apply_touch(&pairs)?;
            // Exactly one retry; a second miss fails closed.
            build(scope)
        }
        Err(other) => Err(other),
    }
}
