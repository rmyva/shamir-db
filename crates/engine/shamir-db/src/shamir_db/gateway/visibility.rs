use shamir_query_types::batch::{BatchError, VisibilityState, VisibilityWait};

use crate::access::Actor;

use crate::shamir_db::ShamirDb;

impl ShamirDb {
    /// Read-only reconciliation, open to whoever may read the dictionary of the
    /// repository: a user of one table waits for their own write.
    /// cancel-safe: yes - authorization and lookup are read-only; observation
    /// owns only the gate's temporary waiter, never a transaction or snapshot.
    pub async fn wait_for_visibility(
        &self,
        actor: Actor,
        db: &str,
        repo: &str,
        version: u64,
        wait: VisibilityWait,
    ) -> Result<VisibilityState, BatchError> {
        self.authorize_dictionary_read(&actor, db, repo)
            .await
            .map_err(|e| BatchError::query_coded("", "access_denied", e.to_string()))?;
        let database = self
            .get_db(db)
            .ok_or_else(|| BatchError::query_coded("", "unknown_db", "database not found"))?;
        let repository = database
            .get_repo(repo)
            .ok_or_else(|| BatchError::query_coded("", "not_found", "repository not found"))?;
        repository
            .observe_visibility(version, wait)
            .await
            .map_err(|e| BatchError::query_coded("", e.code().unwrap_or("query"), e.to_string()))
    }
}
