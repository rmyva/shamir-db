use shamir_query_types::admin::{
    SeedCatalogueLiveStatus, SeedInstallationState, SeedLineageIdentity, SeedRepositoryLiveStatus,
    SeedStatusRow,
};

use crate::types::value::QueryValue;
use crate::{DbError, DbResult, ShamirDb};

use super::catalogue::streams;
use super::SeedRefusal;

impl ShamirDb {
    /// The typed (reply-record ID 8) expansion of the subscription records:
    /// identical stream resolution and identical engine reads (one pass, no
    /// second catalogue read), but each row is the TYPED row with the variant
    /// chosen at the point that generated it — [`SeedStatusRow::Repository`]
    /// at expansion time, [`SeedStatusRow::Catalogue`] at the
    /// per-subscription fallback. Both codecs answer this typed record; a
    /// `u64` above `i64::MAX` rides the typed row exactly, and an
    /// unrepresentable catalogue record (unmodelled key or unshaped leaf) is
    /// an explicit refusal — never silently re-projected.
    pub(crate) async fn seed_status_rows(
        &self,
        records: Vec<QueryValue>,
    ) -> DbResult<Vec<SeedStatusRow>> {
        let mut rows = Vec::new();
        for record in records {
            let profile = record["profile"].as_str().unwrap_or("");
            let targets = match streams(self, profile).await {
                Ok(targets) => targets,
                Err(SeedRefusal::Storage) => {
                    return Err(DbError::Internal(
                        "replication status: the profile could not be read".to_owned(),
                    ))
                }
                Err(_) => Vec::new(),
            };
            let mut emitted = false;
            for stream in targets {
                let Some(name) = stream.scope.repo else {
                    continue;
                };
                let Some(repo) = self
                    .get_db(&stream.scope.db)
                    .and_then(|db| db.get_repo(&name))
                else {
                    continue;
                };
                let row = self
                    .repository_row(&record, &stream.scope.db, &name, &repo)
                    .await?;
                rows.push(SeedStatusRow::Repository(Box::new(row)));
                emitted = true;
            }
            if !emitted {
                let fallback = SeedCatalogueLiveStatus::from_record(record).ok_or_else(|| {
                    DbError::Internal(
                        "replication status: the catalogue fallback record is not \
                         representable in the numeric form (unmodelled key or unshaped \
                         leaf)"
                            .to_owned(),
                    )
                })?;
                rows.push(SeedStatusRow::Catalogue(fallback));
            }
        }
        Ok(rows)
    }

    /// One typed repository row for a resolved stream: the same reads and
    /// the same presence rules as the named arm (`present nil` for absent
    /// facts, both state keys copying the catalogue state, next pull =
    /// checked bookmark + 1), as typed fields. A `name`, `state`,
    /// `status_message` or `last_terminal_reason` leaf that is not the
    /// modelled shape is an explicit internal refusal — the numeric form
    /// never guesses a scalar.
    async fn repository_row(
        &self,
        record: &QueryValue,
        db: &str,
        repo_name: &str,
        repo: &shamir_engine::repo::RepoInstance,
    ) -> DbResult<SeedRepositoryLiveStatus> {
        let name = scalar_text(record, "name")?;
        let state = scalar_text(record, "state")?;
        let status_message = optional_text(record, "status_message")?;
        let last_terminal_reason = optional_text(record, "last_terminal_reason")?;
        let identity =
            shamir_engine::meta::repl_bookmark::load_fence_record(&repo.tx_info_store().await?)
                .await?;
        let recorded_identity = identity.map(|record| SeedLineageIdentity {
            lineage_id: record.lineage_id,
            history_epoch: record.history_epoch,
        });
        let observed_identity =
            identity
                .and_then(|record| record.observed_identity)
                .map(|observed| SeedLineageIdentity {
                    lineage_id: observed.lineage_id,
                    history_epoch: observed.history_epoch,
                });
        let bookmark = repo.visible_replication_bookmark().await?;
        let gap = repo.certified_gap_interval().await?;
        let install =
            shamir_engine::repo::SeedInstallState::load(&repo.tx_info_store().await?).await?;
        let (installation_state, receipt) = match install {
            Some(shamir_engine::repo::SeedInstallState::Complete(receipt)) => {
                (SeedInstallationState::Complete, Some(receipt))
            }
            Some(shamir_engine::repo::SeedInstallState::Installing(receipt)) => {
                (SeedInstallationState::Installing, Some(receipt))
            }
            None => (SeedInstallationState::Ordinary, None),
        };
        Ok(SeedRepositoryLiveStatus {
            db: db.to_owned(),
            repo: repo_name.to_owned(),
            name,
            state: state.clone(),
            subscription_state: state,
            status_message,
            last_terminal_reason,
            recorded_identity,
            observed_identity,
            upstream_bookmark: Some(bookmark),
            next_pull_version: bookmark.checked_add(1),
            local_consistent_version: Some(repo.consistent_version().await?),
            certified_gap_first: gap.map(|(first, _)| first),
            certified_gap_through: gap.map(|(_, through)| through),
            artifact_digest: receipt.as_ref().map(|r| r.artifact_digest.clone()),
            source_db: receipt.as_ref().map(|r| r.source_db.clone()),
            source_repo: receipt.as_ref().map(|r| r.source_repo.clone()),
            source_lineage_id: receipt.as_ref().map(|r| r.source_identity.lineage_id),
            source_history_epoch: receipt.as_ref().map(|r| r.source_identity.history_epoch),
            seed_source_version: receipt.as_ref().map(|r| r.source_version),
            local_baseline_version: receipt.as_ref().map(|r| r.local_baseline),
            schema_digest: receipt.as_ref().map(|r| r.schema_digest.clone()),
            installation_state,
        })
    }
}

/// A required `Str` leaf of the catalogue record, as owned text.
fn scalar_text(record: &QueryValue, key: &str) -> DbResult<String> {
    match &record[key] {
        QueryValue::Str(text) => Ok(text.clone()),
        other => Err(DbError::Internal(format!(
            "replication status: catalogue key {key:?} is not a text leaf in the \
             numeric form, got {other:?}"
        ))),
    }
}

/// An optional `Str` leaf: present nil (`QueryValue::Null`) and a missing
/// key both decode to `None`, keeping missing distinct only on the named
/// path where the raw record is carried unchanged.
fn optional_text(record: &QueryValue, key: &str) -> DbResult<Option<String>> {
    match &record[key] {
        QueryValue::Null => Ok(None),
        QueryValue::Str(text) => Ok(Some(text.clone())),
        other => Err(DbError::Internal(format!(
            "replication status: catalogue key {key:?} is not a text-or-nil leaf in \
             the numeric form, got {other:?}"
        ))),
    }
}
