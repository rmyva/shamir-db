//! Dictionary control ops 60 (dump) / 61 (touch) as [`Client`] methods, and
//! the discard of a cached dictionary.

use std::sync::Arc;

use shamir_query_builder::batch::{Batch, Handle};
use shamir_query_builder::ddl;
use shamir_query_types::admin::DictionaryReceipt;
use shamir_query_types::read::OpSlot;

use super::receipts::{
    apply_dump_to_field_map, apply_touched_pairs, decode_dictionary_receipt, expect_dump_receipt,
    validate_bijection,
};
use crate::error::{client_batch_error, ClientError};
use crate::interner_cache::naming::RepoNames;
use crate::Client;

/// Outcome of a fenced dictionary request. `Moved` means the repository's
/// dictionary incarnation is no longer the cached one: nothing was cached.
pub(crate) enum Fenced<T> {
    Done(T),
    Moved(String),
}

impl<T> Fenced<T> {
    fn into_result(self) -> Result<T, ClientError> {
        match self {
            Fenced::Done(value) => Ok(value),
            Fenced::Moved(message) => Err(ClientError::Protocol(message)),
        }
    }
}

impl Client {
    /// Reference the interner cache registry (e.g. for builder planning).
    pub fn interner_cache(&self) -> &Arc<crate::interner_cache::InternerCacheRegistry> {
        &self.interner_cache
    }

    /// Pull the FULL current `(name, id)` dictionary for `(db, repo)` into the
    /// cache. Guards the first call with the per-`FieldMap` `OnceCell` so that
    /// concurrent first-callers share one dump roundtrip (stampede guard).
    /// Subsequent calls re-dump unconditionally (use [`refresh_repo`] for the
    /// delta path).
    pub async fn dump_repo(&self, db: &str, repo: &str) -> Result<(), ClientError> {
        let fm = self.interner_cache().get_or_create(db, repo);

        // The OnceCell coalesces concurrent initial dumps; later callers run
        // this operation unconditionally, as required by dump_repo's contract.
        fm.ensure_populated(|| {
            let fm = Arc::clone(&fm);
            let db = db.to_string();
            let repo = repo.to_string();
            async move {
                let fm = fm.clone();
                let mut batch = Batch::new();
                let handle: Handle = batch.op("_ic_dump", ddl::interner_dump().repo(&repo));
                let slot = OpSlot(handle.slot());
                let req = batch.try_build().map_err(client_batch_error)?;
                let resp = self.execute_as_built(&db, req).await?;
                let dump = expect_dump_receipt(
                    decode_dictionary_receipt(&resp, slot, "interner_dump")?,
                    "interner_dump",
                )?;
                // §B.7: a dictionary-incarnation change discards both
                // directions (and the watermark) before the fresh merge;
                // the clear, the merge and the entry replacement run in one
                // atomic entry step so a concurrent fenced touch can neither
                // observe the cleared map nor populate the replaced entry.
                // Recording the delivered Inc also fences later touches and
                // delta refreshes on it (§B.2: the dump reply carries the
                // Inc of the dumped snapshot).
                self.dictionary_cache().record_dump(
                    &db,
                    &repo,
                    dump.incarnation,
                    dump.watermark,
                    &fm,
                    |legacy, incarnation_changed| {
                        if incarnation_changed {
                            legacy.clear();
                        }
                        apply_dump_to_field_map(legacy, &dump, None)
                    },
                )?;
                Ok(())
            }
        })
        .await?;
        Ok(())
    }

    /// Delta refresh (§B.3): pull only entries with id > the cache's
    /// completeness watermark `W`, fenced on the cached dictionary
    /// incarnation `Inc`. The reply must carry the exact requested fence;
    /// a mismatch, watermark regression or entry outside the requested
    /// interval is refused before any merge. Without a known Inc the
    /// refresh falls back to a full dump (§B.2).
    pub async fn refresh_repo(&self, db: &str, repo: &str) -> Result<(), ClientError> {
        self.refresh_once(db, repo).await?.into_result()
    }

    /// [`Self::refresh_repo`] reporting a moved incarnation as a value.
    pub(crate) async fn refresh_once(
        &self,
        db: &str,
        repo: &str,
    ) -> Result<Fenced<()>, ClientError> {
        let fm = self.interner_cache().get_or_create(db, repo);
        let fence = self.dictionary_cache().incarnation_of(db, repo);
        let mut op = ddl::interner_dump().repo(repo);
        if let Some(inc) = fence {
            op = op.since(fm.epoch()).incarnation(inc);
        }
        let since = fence.map(|_| fm.epoch());
        let mut batch = Batch::new();
        let handle: Handle = batch.op("_ic_refresh", op);
        let slot = OpSlot(handle.slot());
        let resp = self
            .execute_as_built(db, batch.try_build().map_err(client_batch_error)?)
            .await?;
        let dump = expect_dump_receipt(
            decode_dictionary_receipt(&resp, slot, "interner_refresh")?,
            "interner_refresh",
        )?;
        if let Some(inc) = fence {
            if dump.incarnation != inc {
                return Ok(Fenced::Moved(format!(
                    "interner refresh: reply incarnation {:?} does not match the requested fence {inc:?}",
                    dump.incarnation
                )));
            }
        }
        let mut moved = None;
        let recorded = self.dictionary_cache().record_dump(
            db,
            repo,
            dump.incarnation,
            dump.watermark,
            &fm,
            |legacy, incarnation_changed| {
                if incarnation_changed {
                    let message = format!(
                        "interner refresh: cached dictionary incarnation moved off the reply fence {:?} during the refresh; reply not cached",
                        dump.incarnation
                    );
                    moved = Some(message.clone());
                    return Err(ClientError::Protocol(message));
                }
                apply_dump_to_field_map(legacy, &dump, since)
            },
        );
        match moved {
            Some(message) => Ok(Fenced::Moved(message)),
            None => recorded.map(Fenced::Done),
        }
    }

    /// Register `names` against the server's interner for `(db, repo)` and
    /// return mappings in input order (op 61, reply record 21 kind 61,
    /// §B.4). The request is fenced on the cached dictionary incarnation —
    /// with no known Inc the caller must dump via op 60 first. The reply
    /// carries ids in EXACT request order: they are paired with the names
    /// the client SENT, and a count mismatch or Inc mismatch is refused.
    /// Sparse mappings are cached without advancing the completeness
    /// watermark.
    ///
    /// Idempotent: the server returns the existing id for a name already
    /// interned, so re-touching is a cache-confirming no-op. Most callers
    /// never need it: [`Client::execute_named`] registers what a batch names.
    pub async fn touch_fields(
        &self,
        db: &str,
        repo: &str,
        names: &[&str],
    ) -> Result<Vec<(String, u64)>, ClientError> {
        self.touch_once(db, repo, names).await?.into_result()
    }

    /// [`Self::touch_fields`] reporting a moved incarnation as a value.
    pub(crate) async fn touch_once(
        &self,
        db: &str,
        repo: &str,
        names: &[&str],
    ) -> Result<Fenced<Vec<(String, u64)>>, ClientError> {
        let fm = self.interner_cache().get_or_create(db, repo);
        let Some(fence) = self.dictionary_cache().incarnation_of(db, repo) else {
            return Err(ClientError::Protocol(format!(
                "interner_touch: no dictionary incarnation known for (db={db}, repo={repo}); dump via op 60 first"
            )));
        };
        let resolved = || -> Vec<(String, u64)> {
            let known = RepoNames::of(self, db, repo);
            names
                .iter()
                .filter_map(|n| known.id_of(n).map(|id| (n.to_string(), id)))
                .collect()
        };
        // Filter to unknown names — skip the roundtrip entirely if everything
        // is already cached.
        let known = RepoNames::of(self, db, repo);
        let mut unknown: Vec<String> = fm.missing_names(names.iter().copied());
        unknown.retain(|name| known.id_of(name).is_none());
        if unknown.is_empty() {
            return Ok(Fenced::Done(resolved()));
        }
        let mut batch = Batch::new();
        let handle: Handle = batch.op(
            "_ic_touch",
            ddl::interner_touch(unknown.iter().cloned())
                .repo(repo)
                .incarnation(fence),
        );
        let slot = OpSlot(handle.slot());
        let resp = self
            .execute_as_built(db, batch.try_build().map_err(client_batch_error)?)
            .await?;
        let receipt = decode_dictionary_receipt(&resp, slot, "interner_touch")?;
        let DictionaryReceipt::Touch(touch) = receipt else {
            return Err(ClientError::Protocol(
                "interner_touch: expected reply record 21 kind 61 (Touch), got kind 60 (Dump)"
                    .into(),
            ));
        };
        if touch.incarnation != fence {
            return Ok(Fenced::Moved(format!(
                "interner_touch: reply incarnation {:?} does not match the request fence {fence:?}",
                touch.incarnation
            )));
        }
        // Pair the minted ids with the names the client SENT, in exact
        // request order (§B.4); refuse any count mismatch.
        if touch.ids.len() != unknown.len() {
            return Err(ClientError::Protocol(format!(
                "interner_touch: reply carries {} ids for {} requested names",
                touch.ids.len(),
                unknown.len()
            )));
        }
        // Validate the whole reply keeps the mapping a bijection before
        // anything is cached (atomic merge: validate first, apply after).
        let pairs: Vec<(u64, String)> = unknown
            .iter()
            .zip(&touch.ids)
            .map(|(name, id)| (*id, name.clone()))
            .collect();
        validate_bijection(&fm, &pairs)?;
        // Cache all received pairs without moving the completeness
        // watermark, under the cached dictionary entry's incarnation fence:
        // the mirror (`repo_scope`) and the registry `FieldMap` move in one
        // atomic step so a replaced entry is never populated (§B.7).
        if let Err(error) = apply_touched_pairs(
            &fm,
            self.dictionary_cache(),
            db,
            repo,
            fence,
            &pairs,
            touch.observed_high,
        ) {
            return match error {
                ClientError::Protocol(message) => Ok(Fenced::Moved(message)),
                other => Err(other),
            };
        }
        // Return the full input set's resolved mappings (touches + already-known).
        Ok(Fenced::Done(resolved()))
    }

    /// Resolve a field name to its interner id from the cache, the dictionary
    /// delivered at authorization included. `None` if the name is not cached
    /// (call [`dump_repo`] / [`touch_fields`] first).
    ///
    /// §9.4 guard: `name` is an opaque STRING. `"42"` resolves to the field
    /// whose name is "42"; it is NEVER parsed to the integer 42. Ids come only
    /// from server responses inserted via [`FieldMap::insert_entry`].
    pub fn resolve_field(&self, db: &str, repo: &str, name: &str) -> Option<u64> {
        RepoNames::of(self, db, repo).id_of(name)
    }

    /// Build a builder-side [`RepoDictionaryScope`] for `(db, repo)` from
    /// the cache (FK1-D §4). `None` when no dictionary was delivered for
    /// the repo — the caller must dump via op 60 first (never lower against
    /// an empty scope). This is the low-level numeric path; the one-call
    /// path is [`Client::execute_named`]. It declares a repository, so only
    /// the `Batch::try_*` entries take it (a bare builder value is refused).
    pub fn repo_scope(
        &self,
        db: &str,
        repo: &str,
    ) -> Option<shamir_query_builder::RepoDictionaryScope> {
        let (incarnation, map) = self.dictionary_cache().repo_dictionary(db, repo)?;
        // The wire codec forbids zero ids; filter defensively so the
        // bijection-building `from_entries` can never fail here.
        let entries: Vec<(u64, String)> = map
            .entries()
            .into_iter()
            .filter(|(id, _)| *id != 0)
            .collect();
        shamir_query_builder::RepoDictionaryScope::from_entries(repo, incarnation, &entries).ok()
    }

    /// Reverse lookup: interner id → field name, from the cache.
    pub fn field_name(&self, db: &str, repo: &str, id: u64) -> Option<String> {
        RepoNames::of(self, db, repo).name_of(id)
    }

    /// Drop everything cached for `(db, repo)`; the next use dumps again.
    pub(crate) fn forget_dictionary(&self, db: &str, repo: &str) {
        self.dictionary_cache().forget(db, repo);
        self.interner_cache().remove(db, repo);
    }

    /// [`Self::forget_dictionary`] for every repository of `db`.
    pub(crate) fn forget_database(&self, db: &str) {
        self.dictionary_cache().forget_database(db);
        self.interner_cache().remove_database(db);
    }
}
