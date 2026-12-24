use shamir_db::engine::BoundedJournalRead;
use shamir_db::ShamirDb;
use shamir_tunables::instance_defaults::JOURNAL_BACKFILL_LIMIT;

use super::journal_source::JournalSource;
use crate::subscriptions::cache::journal_page_cache::journal_pages;
use crate::subscriptions::core::dictionary_watch::DictionaryWatch;

pub(crate) struct DbJournalSource<'a> {
    pub db: &'a ShamirDb,
    pub name: &'a str,
    pub watch: &'a DictionaryWatch,
}

impl JournalSource for DbJournalSource<'_> {
    fn quarantined(&self, repo: &str) -> bool {
        self.db.read_quarantine_reason(self.name, repo).is_some()
    }

    async fn end_cut(&self, repo: &str) -> Option<u64> {
        // One source gone ends the stream: every repository is drained to what
        // it holds now.
        if !self.watch.source_gone(self.db, self.name, None) {
            return None;
        }
        // The drop waited for the table's writes: none has a later version. A
        // repository that cannot be read any more has nothing left to deliver.
        let instance = self.db.get_db(self.name).and_then(|db| db.get_repo(repo));
        let Some(instance) = instance else {
            return Some(0);
        };
        Some(
            instance
                .tx_gate()
                .await
                .map_or(0, |gate| gate.version_allocation_high_water_mark()),
        )
    }

    async fn end_changed(&self) {
        self.watch.wait_source_gone(self.db, self.name).await
    }

    async fn read(&self, repo: &str, from: u64) -> Result<BoundedJournalRead, String> {
        // A quarantined or vanished repository is refused by the read below,
        // which no shared page may stand in for.
        if self.db.read_quarantine_reason(self.name, repo).is_none() {
            let instance = self.db.get_db(self.name).and_then(|db| db.get_repo(repo));
            if let Some(instance) = instance {
                let gate = instance.tx_gate().await.map_err(|e| e.to_string())?;
                let cut = instance
                    .journal_cut_horizon()
                    .await
                    .map_err(|e| e.to_string())?;
                let stamp = (gate.completion().watermark(), cut);
                let token = instance.write_domain().token();
                return journal_pages()
                    .page(token, stamp, from, || async move {
                        instance
                            .read_changelog_bounded(from, JOURNAL_BACKFILL_LIMIT)
                            .await
                            .map_err(|error| error.to_string())
                    })
                    .await;
            }
        }
        self.db
            .read_changelog_bounded(self.name, repo, from, JOURNAL_BACKFILL_LIMIT)
            .await
            .map_err(|error| error.to_string())?
            .ok_or_else(|| "journal repository unavailable".to_owned())
    }

    async fn progress(&self, repo: &str, target: u64) -> Result<(), String> {
        match self
            .db
            .await_changelog_progress(self.name, repo, target)
            .await
            .map_err(|error| error.to_string())?
        {
            Some(shamir_tx::repo_tx_gate::VisibleOutcome::Visible) => Ok(()),
            Some(shamir_tx::repo_tx_gate::VisibleOutcome::ReopenRequired) | None => {
                Err("journal repository unavailable or requires reopen".to_owned())
            }
        }
    }
}
