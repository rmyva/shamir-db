use shamir_engine::repo::SeedReceipt;
use shamir_query_types::admin::ReplDirection;
use shamir_query_types::wire::repl::{ReplRepoInfo, ReplResponse};
use shamir_types::codecs::basic::from_query_value;

use crate::query::admin::CreateSubscriptionOp;
use crate::query::batch::BatchError;
use crate::types::value::QueryValue;
use crate::ShamirDb;

use super::catalogue::{binding, matches_scope, receipt, rows, streams};
use super::SeedRefusal;

/// The refusal code is stable; the typed error text (it names the remedy) is
/// logged because `SeedRefusal` stays a plain `Copy` code.
pub(crate) fn atomic_batch_refusal(error: shamir_storage::error::DbError) -> SeedRefusal {
    log::warn!("replication seed admission refused: {error}");
    SeedRefusal::AtomicBatchUnsupported
}

pub(crate) fn batch_error(reason: SeedRefusal) -> BatchError {
    BatchError::QueryError {
        alias: String::new(),
        message: reason.to_string(),
        code: Some(reason.code().into()),
    }
}

/// Metadata-only fence; callers must invoke before decoding ANY event payload.
pub fn fence_metadata(
    receipt: &SeedReceipt,
    lineage: Option<[u8; 16]>,
    epoch: Option<u64>,
    schema: Option<&str>,
) -> Result<(), SeedRefusal> {
    let lineage = lineage.ok_or(SeedRefusal::MissingIdentity)?;
    let epoch = epoch.ok_or(SeedRefusal::MissingIdentity)?;
    if lineage != receipt.source_identity.lineage_id {
        return Err(SeedRefusal::WrongIdentity);
    }
    if epoch != receipt.source_identity.history_epoch {
        return Err(SeedRefusal::WrongHistoryEpoch);
    }
    if schema != Some(receipt.schema_digest.as_str()) {
        return Err(SeedRefusal::WrongSchema);
    }
    Ok(())
}

pub fn validate_seed_hello(
    receipt: &SeedReceipt,
    bookmark: u64,
    publication: &str,
    hello: &ReplResponse,
) -> Result<(), SeedRefusal> {
    bookmark
        .checked_add(1)
        .ok_or(SeedRefusal::BookmarkOverflow)?;
    let ReplResponse::Hello { repos, .. } = hello else {
        return Err(SeedRefusal::UpstreamUnavailable);
    };
    let repo = hello_repo(receipt, repos)?;
    fence_metadata(
        receipt,
        repo.repo_lineage_id,
        repo.history_epoch,
        repo.schema_digest.as_deref(),
    )?;
    let publication = repo
        .publications
        .iter()
        .find(|item| item.create_publication == publication)
        .ok_or(SeedRefusal::WrongPublication)?;
    if publication.scopes.len() != 1 {
        return Err(SeedRefusal::WrongScope);
    }
    let scope = &publication.scopes[0];
    if scope.db != receipt.source_db
        || scope.repo.as_deref() != Some(receipt.source_repo.as_str())
        || scope.table.is_some()
    {
        return Err(SeedRefusal::WrongScope);
    }
    if repo.gap_through.is_some_and(|through| through > bookmark)
        || repo.journal_floor
            > bookmark
                .checked_add(1)
                .ok_or(SeedRefusal::BookmarkOverflow)?
    {
        return Err(SeedRefusal::HorizonAboveBookmark);
    }
    if repo.settled_version.ok_or(SeedRefusal::SourceRegression)? < receipt.source_version {
        return Err(SeedRefusal::SourceRegression);
    }
    Ok(())
}

fn hello_repo<'a>(
    receipt: &SeedReceipt,
    repos: &'a [ReplRepoInfo],
) -> Result<&'a ReplRepoInfo, SeedRefusal> {
    repos
        .iter()
        .find(|repo| repo.db == receipt.source_db && repo.repo == receipt.source_repo)
        .ok_or(SeedRefusal::MissingIdentity)
}

pub(super) async fn check_owners(
    home: &ShamirDb,
    name: &str,
    receipt: &SeedReceipt,
) -> Result<(), SeedRefusal> {
    for row in rows(home, "subscriptions")
        .await
        .map_err(SeedRefusal::storage)?
    {
        if row["name"].as_str() == Some(name) {
            continue;
        }
        // A row whose profile is missing or unresolved owns no stream.
        let Some(profile) = row["profile"].as_str() else {
            continue;
        };
        let owned = match streams(home, profile).await {
            Ok(owned) => owned,
            Err(SeedRefusal::Storage) => return Err(SeedRefusal::Storage),
            Err(_) => continue,
        };
        for stream in owned {
            if stream.direction == ReplDirection::Pull
                && stream.scope.db == receipt.source_db
                && (stream.scope.repo.is_none()
                    || stream.scope.repo.as_deref() == Some(receipt.source_repo.as_str()))
            {
                // P1-D.1 (round-3 verdict): identical replacement receipt on
                // a QUARANTINED sibling = two views of one recovery, not
                // two competing owners. A HEALTHY sibling with the same
                // receipt is a competing owner — a durable-state property
                // that must not depend on the network probe.
                //
                // Round 6 item 6 — the OVERLAP RULE: a healthy same-receipt
                // sibling on a shared destination is a competing ACTIVE
                // writer (refused, as coded above). Two QUARANTINED
                // subscriptions overlapping one destination are NOT
                // simultaneous active writers: the destination's protection
                // is COVERAGE AGGREGATION — every covering quarantined row
                // must be resolved before the destination serves again
                // (clearing one never clears the other's protection).
                // COUNTERFACTUAL: treating overlap as active-writer
                // competition (or clearing protection once one sibling is
                // resolved) turns the still-refused shared-destination
                // assertions in `binding_scope_overlap_clearing_through_
                // real_reseed_resume` and `t15` red.
                let expected_receipt = super::super::helpers::to_qv(receipt)
                    .map_err(|_| SeedRefusal::ConflictingBinding)?;
                if crate::repl_binding::row_is_quarantined(&row)
                    && row.get("seed_receipt") == Some(&expected_receipt)
                {
                    continue;
                }
                return Err(SeedRefusal::CompetingOwner);
            }
        }
    }
    Ok(())
}

impl ShamirDb {
    pub(crate) async fn validate_seed_profile_change(
        &self,
        profile: &str,
        proposed: &[crate::query::admin::ReplStream],
    ) -> Result<(), SeedRefusal> {
        for row in rows(self, "subscriptions")
            .await
            .map_err(SeedRefusal::storage)?
        {
            if row["profile"].as_str() != Some(profile) {
                continue;
            }
            // A profile that does not exist yet has no current streams to protect.
            let current = match streams(self, profile).await {
                Ok(current) => current,
                Err(SeedRefusal::Storage) => return Err(SeedRefusal::Storage),
                Err(_) => Vec::new(),
            };
            for stream in current {
                let Some(name) = stream.scope.repo else {
                    continue;
                };
                let Some(repo) = self
                    .get_db(&stream.scope.db)
                    .and_then(|db| db.get_repo(&name))
                else {
                    continue;
                };
                if let Some(receipt) = receipt(&repo).await? {
                    if !matches_scope(proposed, &receipt) {
                        return Err(SeedRefusal::WrongScope);
                    }
                }
            }
        }
        Ok(())
    }
    pub(crate) async fn validate_seed_resume_action(
        &self,
        record: &QueryValue,
        action: &crate::query::admin::SubAction,
    ) -> Result<(), SeedRefusal> {
        match action {
            crate::query::admin::SubAction::Resume => self.validate_seed_resume(record).await,
            crate::query::admin::SubAction::Pause => Ok(()),
            crate::query::admin::SubAction::SetProfile(_) => {
                if record.get("seed_receipt").is_some() {
                    Err(SeedRefusal::WrongScope)
                } else {
                    Ok(())
                }
            }
        }
    }
    pub(crate) async fn bind_seed_creation(
        &self,
        op: &CreateSubscriptionOp,
        record: &mut QueryValue,
    ) -> Result<(), SeedRefusal> {
        // S5c-X PR8b-2: an unresolvable profile is a REFUSAL, and the
        // executable destination set must bind (a wildcard/db-wide Pull
        // scope is refused) — the binding is the durable quarantine
        // authority, so it must be knowable at creation.
        let scope = streams(self, &op.profile).await?;
        crate::repl_binding::SubscriptionBinding::from_streams(&op.create_subscription, &scope)
            .map_err(|_| SeedRefusal::WrongScope)?;
        for stream in &scope {
            let Some(database) = self.get_db(&stream.scope.db) else {
                continue;
            };
            for name in database.list_repos() {
                if stream.scope.repo.as_ref().is_some_and(|repo| repo != &name) {
                    continue;
                }
                let Some(repo) = database.get_repo(&name) else {
                    continue;
                };
                if stream.direction == ReplDirection::Pull {
                    repo.validate_repo_wide_atomic_batch(&format!("{}/{name}", stream.scope.db))
                        .map_err(atomic_batch_refusal)?;
                }
                if let Some(receipt) = receipt(&repo).await? {
                    if !matches_scope(&scope, &receipt) {
                        return Err(SeedRefusal::WrongScope);
                    }
                    if !op.paused {
                        return Err(SeedRefusal::ConflictingBinding);
                    }
                    check_owners(self, &op.create_subscription, &receipt).await?;
                    binding(record, &receipt).map_err(|_| SeedRefusal::ConflictingBinding)?;
                }
            }
        }
        Ok(())
    }

    pub(crate) async fn validate_seed_resume(
        &self,
        record: &QueryValue,
    ) -> Result<(), SeedRefusal> {
        let profile = record["profile"].as_str().ok_or(SeedRefusal::WrongScope)?;
        // S5c-X PR8b-2: every row carries a valid binding now, so an
        // unresolvable profile is a refusal — no "unbound legacy row"
        // branch remains.
        let scope = streams(self, profile).await?;
        if let Some(bound) = record.get("seed_receipt") {
            let bound: SeedReceipt =
                from_query_value(bound).map_err(|_| SeedRefusal::ConflictingBinding)?;
            if !matches_scope(&scope, &bound) {
                return Err(SeedRefusal::WrongScope);
            }
            let bound_repo = self
                .get_db(&bound.source_db)
                .and_then(|db| db.get_repo(&bound.source_repo))
                .ok_or(SeedRefusal::IncompleteInstall)?;
            bound_repo
                .validate_repo_wide_atomic_batch(&format!(
                    "{}/{}",
                    bound.source_db, bound.source_repo
                ))
                .map_err(atomic_batch_refusal)?;
            if receipt(&bound_repo).await?.as_ref() != Some(&bound) {
                return Err(SeedRefusal::ConflictingBinding);
            }
        }
        for stream in &scope {
            let Some(database) = self.get_db(&stream.scope.db) else {
                continue;
            };
            for name in database.list_repos() {
                if stream.scope.repo.as_ref().is_some_and(|repo| repo != &name) {
                    continue;
                }
                let Some(repo) = database.get_repo(&name) else {
                    continue;
                };
                if stream.direction == ReplDirection::Pull {
                    repo.validate_repo_wide_atomic_batch(&format!("{}/{name}", stream.scope.db))
                        .map_err(atomic_batch_refusal)?;
                }
                let Some(receipt) = receipt(&repo).await? else {
                    continue;
                };
                if !matches_scope(&scope, &receipt) {
                    return Err(SeedRefusal::WrongScope);
                }
                check_owners(
                    self,
                    record["name"].as_str().ok_or(SeedRefusal::WrongScope)?,
                    &receipt,
                )
                .await?;
                let gate = repo.tx_gate().await.map_err(SeedRefusal::storage)?;
                if gate.requires_reopen() {
                    return Err(SeedRefusal::ReopenRequired);
                }
                let bookmark = repo
                    .replication_bookmark()
                    .await
                    .map_err(SeedRefusal::storage)?;
                bookmark
                    .checked_add(1)
                    .ok_or(SeedRefusal::BookmarkOverflow)?;
                let hello = self
                    .probe_seed_upstream(
                        record["upstream"]
                            .as_str()
                            .ok_or(SeedRefusal::UpstreamUnavailable)?,
                    )
                    .await?;
                validate_seed_hello(
                    &receipt,
                    bookmark,
                    record["publication"]
                        .as_str()
                        .ok_or(SeedRefusal::WrongPublication)?,
                    &hello,
                )?;
            }
        }
        Ok(())
    }
}
