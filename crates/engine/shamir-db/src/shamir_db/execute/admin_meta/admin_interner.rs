//! Admin handlers: InternerDump, InternerTouch (Stage 5d).
//!
//! Both ops target the per-repo interner that lives on `RepoInstance`.
//! They are transport-only: the server resolves ids / names; building a
//! client-side auto-cache is deferred to Stage 5.

use crate::query::batch::{BatchError, BatchOp};
use crate::query::read::QueryResult;
use shamir_query_types::admin::types::{
    DictionaryDumpReceipt, DictionaryReceipt, DictionaryTouchReceipt,
};
use shamir_query_types::read::receipts::TypedReplyDto;
use shamir_types::core::interner::quota::{
    MAX_REGISTRATION_NAMES_PER_REQUEST, MAX_REGISTRATION_NAME_BYTES, MAX_REPO_REGISTRATION_BYTES,
    MAX_REPO_REGISTRATION_NAMES,
};
use shamir_types::core::interner::Interner;

const MAX_REGISTRATION_BYTES_PER_REQUEST: usize = 60 * 1024;

use super::admin_dispatch::ShamirAdminExecutor;
use super::helpers::admin_typed_result;

impl ShamirAdminExecutor {
    /// Dump the repo interner dictionary (id → name).
    ///
    /// Read-style admin op, authorized by
    /// [`ShamirDb::authorize_dictionary_read`](crate::ShamirDb::authorize_dictionary_read).
    /// Without `since` the full dictionary is returned; with `since` only
    /// entries with id > `since` are (delta refresh).
    ///
    /// The reported `watermark` is the highest gap-free id present in the
    /// returned snapshot — the `entries_after` high-water mark, or for a
    /// full dump the max id among `all_entries()`. This is deliberately
    /// NOT `interner.len()`: under concurrent `touch_ind` the forward
    /// map's `len()` can outrun the reverse vec by a window, so using
    /// `len()` would advertise an id whose name was not actually returned.
    pub(super) async fn handle_interner_dump(
        &self,
        batch_op: &BatchOp,
    ) -> Result<QueryResult, BatchError> {
        let BatchOp::InternerDump(op) = batch_op else {
            unreachable!("handle_interner_dump called with non-InternerDump op");
        };

        let err = |msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: None,
        };
        let err_code = |code: &str, msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: Some(code.to_string()),
        };
        let err_access =
            |e: shamir_types::access::AccessError| err_code("access_denied", e.to_string());

        self.shamir
            .authorize_dictionary_read(&self.actor, &self.db_name, &op.interner_dump)
            .await
            .map_err(err_access)?;

        let repo = self
            .shamir
            .get_db(&self.db_name)
            .and_then(|db| self.pinned.resolve(&db, &op.interner_dump))
            .ok_or_else(|| {
                err(format!(
                    "Repository '{}.{}' not found",
                    self.db_name, op.interner_dump
                ))
            })?;
        let permit = repo
            .write_domain()
            .admit()
            .await
            .map_err(|e| err(e.to_string()))?;
        let fence = repo
            .dictionary_incarnation_admitted(&permit)
            .await
            .map_err(|e| err(e.to_string()))?;
        let mgr = repo.repo_interner().await.map_err(|e| err(e.to_string()))?;
        let interner = mgr.get().await.map_err(|e| err(e.to_string()))?;

        let since = op.since.unwrap_or(0);
        let snapshot = interner.dictionary_snapshot(since).map_err(|_| {
            err_code(
                "invalid_request",
                "interner cursor is ahead of the contiguous dictionary".to_string(),
            )
        })?;
        Ok(admin_typed_result(TypedReplyDto::DictionaryReceipt(
            DictionaryReceipt::Dump(DictionaryDumpReceipt {
                incarnation: fence.incarnation,
                watermark: snapshot.watermark,
                entries: snapshot
                    .entries
                    .into_iter()
                    // #2694: move the owned spelling instead of copying it.
                    .map(|(key, name)| (key.id(), name.0))
                    .collect(),
            }),
        )))?
    }

    /// Register field NAMES, returning the assigned ids in request order.
    ///
    /// Write-style admin op, authorized by
    /// [`ShamirDb::authorize_dictionary_write`](crate::ShamirDb::authorize_dictionary_write):
    /// writing a table needs the ids of its new field names.
    /// Newly-minted ids are persisted (`mgr.persist()`) so they survive a
    /// crash. §9.4: a key is ALWAYS a name; `"42"` interns to whatever id
    /// the interner assigns, never raw id 42.
    pub(super) async fn handle_interner_touch(
        &self,
        batch_op: &BatchOp,
    ) -> Result<QueryResult, BatchError> {
        let BatchOp::InternerTouch(op) = batch_op else {
            unreachable!("handle_interner_touch called with non-InternerTouch op");
        };

        let err = |msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: None,
        };
        let err_code = |code: &str, msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: Some(code.to_string()),
        };
        let err_access =
            |e: shamir_types::access::AccessError| err_code("access_denied", e.to_string());

        self.shamir
            .authorize_dictionary_write(&self.actor, &self.db_name, &op.interner_touch)
            .await
            .map_err(err_access)?;

        let registration_bytes = op
            .names
            .iter()
            .try_fold(0usize, |total, name| total.checked_add(name.len()));
        if op.names.len() > MAX_REGISTRATION_NAMES_PER_REQUEST
            || registration_bytes.is_none_or(|bytes| bytes > MAX_REGISTRATION_BYTES_PER_REQUEST)
            || op.names.iter().any(|name| {
                name.len() > MAX_REGISTRATION_NAME_BYTES
                    || Interner::validate_registration_name(name).is_err()
            })
        {
            return Err(err_code(
                "invalid_request",
                "interner registration rejected".to_string(),
            ));
        }

        let repo = self
            .shamir
            .get_db(&self.db_name)
            .and_then(|db| self.pinned.resolve(&db, &op.interner_touch))
            .ok_or_else(|| {
                err(format!(
                    "Repository '{}.{}' not found",
                    self.db_name, op.interner_touch
                ))
            })?;
        let permit = repo
            .write_domain()
            .admit()
            .await
            .map_err(|e| err(e.to_string()))?;
        let fence = repo
            .dictionary_incarnation_admitted(&permit)
            .await
            .map_err(|e| err(e.to_string()))?;
        let mgr = repo.repo_interner().await.map_err(|e| err(e.to_string()))?;
        let interner = mgr.get().await.map_err(|e| err(e.to_string()))?;

        // Intern each name idempotently; touch_ind returns New | Exists,
        // both carry the assigned InternerKey. A name already present
        // returns its existing id (idempotent re-touch). On quota failure
        // (acceptance 7) the prefix already interned in THIS request is
        // persisted, and the failed name yields no mapping.
        let mut mappings: Vec<(String, u64)> = Vec::with_capacity(op.names.len());
        for name in &op.names {
            let usage = interner.quota_usage();
            let is_new = interner.get_ind(name).is_none();
            let bytes = u64::try_from(name.len()).unwrap_or(u64::MAX);
            if is_new
                && (usage.0 >= MAX_REPO_REGISTRATION_NAMES
                    || usage.1.saturating_add(bytes) > MAX_REPO_REGISTRATION_BYTES)
            {
                mgr.persist().await.map_err(|pe| err(pe.to_string()))?;
                return Err(err_code(
                    "interner_quota_exceeded",
                    "interner registration rejected".to_string(),
                ));
            }
            match interner.touch_ind(name) {
                Ok(touch) => {
                    let id = touch.into_key().id();
                    interner.require_issued_id(id).map_err(|_| {
                        err_code(
                            "interner_id_not_issued",
                            "interner registration rejected".to_string(),
                        )
                    })?;
                    mappings.push((name.clone(), id));
                }
                Err(_) => {
                    mgr.persist().await.map_err(|pe| err(pe.to_string()))?;
                    return Err(err_code(
                        "interner_quota_exceeded",
                        "interner registration rejected".to_string(),
                    ));
                }
            }
        }

        // Durability: newly-minted ids must survive a crash. persist()
        // writes the delta since the last chunk as an append-only chunk.
        mgr.persist().await.map_err(|e| err(e.to_string()))?;

        let epoch = interner.max_published_id();

        Ok(admin_typed_result(TypedReplyDto::DictionaryReceipt(
            DictionaryReceipt::Touch(DictionaryTouchReceipt {
                incarnation: fence.incarnation,
                observed_high: epoch,
                ids: mappings.into_iter().map(|(_, id)| id).collect(),
            }),
        )))?
    }
}
