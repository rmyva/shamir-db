use futures::{pin_mut, StreamExt};
use shamir_storage::error::{DbError, DbResult};

use crate::repo::seed::install::{SeedInstallState, SeedReceipt};
use crate::repo::RepoInstance;

use super::inventory::SeedTable;
use super::writer::SeedImageWriter;

impl SeedImageWriter {
    /// Continue an abandoned image of exactly this seed. The caller replays the
    /// whole artifact; [`SeedImageWriter::row`] keeps what reads back
    /// identical. `None` when the image stopped before its tables existed or
    /// belongs to another seed, so only a fresh attempt can help.
    ///
    /// cancel-safe: yes — only in-memory table registrations happen here.
    pub async fn resume(
        repo: RepoInstance,
        receipt: SeedReceipt,
        tables: Vec<SeedTable>,
    ) -> DbResult<Option<Self>> {
        if !cfg!(unix) && !cfg!(test) {
            return Err(DbError::Storage(
                "durable seed installation requires Unix".into(),
            ));
        }
        receipt.validate()?;
        let permit = repo
            .write_domain()
            .admit()
            .await
            .map_err(|error| DbError::Internal(error.to_string()))?;
        let info = repo.tx_info_store().await?;
        match SeedInstallState::load(&info).await? {
            Some(SeedInstallState::Installing(actual)) if actual == receipt => {}
            _ => return Ok(None),
        }
        let configs = match SeedTable::load_configs(&info).await {
            Ok(configs) => configs,
            Err(DbError::NotFound(_)) => return Ok(None),
            Err(error) => return Err(error),
        };
        let bookmark = repo.replication_bookmark().await?;
        if SeedTable::load_inventory(&info).await? != tables
            || configs.iter().any(|config| config.store_id.is_none())
            || repo.table_count() != 0
            || (bookmark != 0 && bookmark != receipt.source_version)
            || repo.tx_gate().await?.requires_reopen()
        {
            return Ok(None);
        }
        for config in configs {
            let name = config.name.clone();
            repo.add_table_admitted(config, &permit).await?;
            let manager = repo.get_table_admitted(&name, &permit).await?;
            if manager.mvcc_store().is_none() || manager.has_any_index() {
                return Err(DbError::Storage(
                    "seed destination must be index-free MVCC".into(),
                ));
            }
        }
        Ok(Some(Self::assemble(repo, receipt, tables, None)))
    }

    /// Whether the image holds exactly as many rows per table as were replayed:
    /// a resumed image may carry rows the artifact does not name. `&mut` keeps
    /// the future `Send` without requiring the writer to be `Sync`.
    pub async fn rows_match(&mut self) -> DbResult<bool> {
        for (table, expected) in self.tables.iter().zip(&self.counts) {
            let manager = self.repo.get_table(&table.name).await?;
            let stream = manager
                .mvcc_snapshot_stream(256, 1)
                .ok_or_else(|| DbError::Storage("seed table has no MVCC history".into()))?;
            pin_mut!(stream);
            let mut found = 0u64;
            while let Some(batch) = stream.next().await {
                found = found.saturating_add(batch?.len() as u64);
            }
            if found != *expected {
                return Ok(false);
            }
        }
        Ok(true)
    }
}
