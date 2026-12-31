//! Cursors and point reads by name: the client supplies the scope fence.

use std::sync::Arc;

use shamir_collections::TFxMap;
use shamir_query_builder::query::Query;
use shamir_query_types::read::{QueryRecord, QueryResult, ReadQuery};
use shamir_query_types::wire::DbResponse;
use shamir_types::types::record_id::RecordId;

use super::learn::{is_full_history, HISTORY_NAMES};
use super::scopes::{NameScopes, NamedBuildError};
use crate::builder::cursor::create_cursor_with_version;
use crate::client::cursor_stream::CursorStream;
use crate::error::ClientError;
use crate::interner_cache::naming::{Absent, ReadNaming, SlotPlan};
use crate::Client;

impl Client {
    /// Open a cursor over a query written with field names; its rows come back
    /// keyed by names, like [`Client::execute_named`].
    ///
    /// The scope fence comes from the dictionary cache. A fence the server
    /// refuses because the repository was re-created is retried once.
    pub async fn open_cursor_named<F>(
        &self,
        db: &str,
        page_size: u32,
        build: F,
    ) -> Result<CursorStream<'_>, ClientError>
    where
        F: Fn(&NameScopes) -> Result<Query, NamedBuildError>,
    {
        let lower = |scopes: &NameScopes| -> Result<ReadQuery, NamedBuildError> {
            Ok(build(scopes)?.build()?)
        };
        let mut retried = false;
        loop {
            let (repo, wanted, ready) = {
                let scopes = self.probing_scopes(db);
                let query = lower(&scopes)?;
                let repo = query.from.repo.clone();
                scopes.require(&repo, None);
                if is_full_history(&query) {
                    for name in HISTORY_NAMES {
                        scopes.require(&repo, Some(name));
                    }
                }
                let wanted = scopes.collected().swap_remove(&repo).unwrap_or_default();
                let ready = scopes
                    .resolved()
                    .and_then(|mut repos| Some((query, scopes.declared(), repos.remove(&repo)?)));
                (repo, wanted, ready)
            };
            let (query, declared, resolution) = match ready {
                Some(ready) => ready,
                None => {
                    let names: Vec<&str> = wanted.iter().map(String::as_str).collect();
                    let mut next_absent = u64::MAX;
                    let resolution = self
                        .learn_repo(db, &repo, &names, true, &mut next_absent)
                        .await
                        .map_err(ClientError::before_sending)?;
                    let mut repos = TFxMap::default();
                    repos.insert(repo.clone(), resolution.clone());
                    let scopes = NameScopes::resolving(repos);
                    let query = lower(&scopes)?;
                    (query, scopes.declared(), resolution)
                }
            };
            let incarnation = resolution.incarnation.ok_or_else(|| {
                ClientError::not_sent(format!("no dictionary incarnation for repo '{repo}'"))
            })?;
            let absent: Absent = resolution
                .absent
                .iter()
                .map(|(name, id)| (*id, name.clone()))
                .collect();
            let naming = Arc::new(ReadNaming {
                plan: SlotPlan::read(&query, &declared)?,
                absent,
                pinned: vec![(repo.clone(), incarnation)],
            });
            let request = create_cursor_with_version(
                u32::from(self.server_query_version()),
                db,
                query,
                page_size,
                &repo,
                incarnation,
            );
            match self.roundtrip(&request).await {
                Ok(DbResponse::CursorPage {
                    cursor_id,
                    page,
                    has_more,
                }) => {
                    return CursorStream::resumed(
                        self, db, naming, page_size, cursor_id, *page, has_more,
                    )
                    .await;
                }
                Ok(other) => {
                    return Err(ClientError::Protocol(format!(
                        "expected CursorPage, got {other:?}"
                    )))
                }
                Err(error) => {
                    if retried || !self.fence_moved(db, &repo, incarnation, &error).await {
                        return Err(error);
                    }
                    retried = true;
                }
            }
        }
    }

    /// [`Client::get_record`] with the fence supplied and the row keyed by
    /// names.
    pub async fn get_record_named(
        &self,
        db: &str,
        repo: &str,
        table: &str,
        key: RecordId,
    ) -> Result<QueryRecord, ClientError> {
        let mut retried = false;
        loop {
            let mut next_absent = u64::MAX;
            let resolution = self
                .learn_repo(db, repo, &[], true, &mut next_absent)
                .await
                .map_err(ClientError::before_sending)?;
            let incarnation = resolution.incarnation.ok_or_else(|| {
                ClientError::not_sent(format!("no dictionary incarnation for repo '{repo}'"))
            })?;
            match self.get_record(db, repo, table, key, incarnation).await {
                Ok(record) => {
                    let naming = ReadNaming {
                        plan: SlotPlan::Rows {
                            repo: repo.to_owned(),
                        },
                        absent: Absent::default(),
                        pinned: vec![(repo.to_owned(), incarnation)],
                    };
                    let page = QueryResult::records_only(vec![record]);
                    let mut page = self.name_page(db, &naming, &page).await?;
                    return page
                        .records
                        .pop()
                        .ok_or_else(|| ClientError::Protocol("record vanished".into()));
                }
                Err(error) => {
                    if retried || !self.fence_moved(db, repo, incarnation, &error).await {
                        return Err(error);
                    }
                    retried = true;
                }
            }
        }
    }

    /// Whether `error` refused a stale scope fence, so the request can be
    /// rebuilt: nothing was executed.
    async fn fence_moved(&self, db: &str, repo: &str, sent: [u8; 16], error: &ClientError) -> bool {
        let ClientError::Db { code, fault, .. } = error else {
            return false;
        };
        match code.as_str() {
            "dictionary_mismatch"
                if fault.as_ref().is_some_and(|fault| {
                    fault.code == shamir_query_types::wire::WireFaultCode::DictionaryMismatch
                        && fault.repo.is_some()
                }) =>
            {
                self.forget_dictionary(db, repo);
                true
            }
            // The fence refusal has no code of its own: a fresh dump tells.
            "invalid_request" => {
                self.dump_repo(db, repo).await.is_ok()
                    && self.dictionary_cache().incarnation_of(db, repo) != Some(sent)
            }
            _ => false,
        }
    }
}
