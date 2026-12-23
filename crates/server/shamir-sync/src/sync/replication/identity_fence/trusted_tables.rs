//! The replica tables whose source identity has to be taken on trust. A replica
//! that held rows before anything recorded which source table they came from
//! cannot tell a source table replaced until then from one that never was: the
//! leader sends the same listing and the same changes in both cases. The
//! subscription's status says so, in every run, until the operator re-creates
//! the replica table or seeds the replica anew.

use shamir_db::engine::repo::RepoInstance;
use shamir_db::engine::tx::apply_replicated::{trusted_tables, unrecorded_tables};
use tracing::warn;

use super::followed_tables::FollowedTables;

#[derive(Default)]
pub(crate) struct TrustedTables {
    /// Surveyed once, before this run applies anything.
    unrecorded: Option<Vec<String>>,
    /// Recorded on trust by an earlier run.
    recorded: Vec<String>,
    /// The tables the source lists.
    listed: Vec<String>,
    /// The note the status has.
    written: Option<String>,
}

impl TrustedTables {
    /// Looks up the replica tables recorded on trust and those that hold rows
    /// and record no source table. A failure is logged and retried by the next
    /// call.
    pub(crate) async fn survey(&mut self, repo: &RepoInstance, bookmark: u64) {
        if self.unrecorded.is_some() {
            return;
        }
        // A replica that has applied nothing holds no row of the source.
        if bookmark == 0 {
            self.unrecorded = Some(Vec::new());
            return;
        }
        let surveyed = async {
            let recorded = trusted_tables(repo.core()).await?;
            Ok::<_, shamir_db::DbError>((recorded, unrecorded_tables(repo.core()).await?))
        };
        match surveyed.await {
            Ok((recorded, unrecorded)) => {
                self.recorded = recorded;
                self.unrecorded = Some(unrecorded);
            }
            Err(error) => warn!("follower_loop: replica tables not surveyed: {error}"),
        }
    }

    pub(crate) fn listed(&mut self, followed: Option<&FollowedTables>) {
        if let Some(followed) = followed {
            self.listed = followed.table_names().map(str::to_owned).collect();
        }
    }

    /// What the status has to say; `None` when nothing is taken on trust.
    pub(crate) fn note(&self) -> Option<String> {
        let mut tables: Vec<&str> = self
            .unrecorded
            .iter()
            .flatten()
            .filter(|table| self.listed.contains(table))
            .chain(&self.recorded)
            .map(String::as_str)
            .collect();
        tables.sort_unstable();
        tables.dedup();
        (!tables.is_empty()).then(|| {
            format!(
                "replica tables '{}' held rows before their source tables were recorded: a \
                 source table replaced before that cannot be detected. If the source dropped \
                 and re-created one, drop and re-create it here and reseed",
                tables.join("', '")
            )
        })
    }

    /// [`Self::note`] while the status does not have it yet.
    pub(crate) fn unwritten(&self) -> Option<String> {
        self.note()
            .filter(|note| self.written.as_ref() != Some(note))
    }

    pub(crate) fn written(&mut self, note: String) {
        self.written = Some(note);
    }
}
