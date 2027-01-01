//! The dictionaries a read or a subscription declares: the cached incarnations
//! go out with the request, and a `dictionary_mismatch` fetches them and sends
//! it once more, if that refusal proves that nothing was executed.

use shamir_query_types::admin::FieldRuleDto;
use shamir_query_types::batch::refusal::{Effects, Outcome};
use shamir_query_types::batch::{
    addressed_repos, field_id_op, field_id_repos, keyed_reply_repos, BatchOp, BatchRequest,
    BatchTreeVisitor,
};
use shamir_query_types::read::ScopeTable;
use shamir_query_types::wire::{DbRequest, DbResponse, WireFaultCode};

use super::retire::retired_dictionaries;
use crate::client::subscription::CheckedSlot;
use crate::error::ClientError;
use crate::{Client, LostOutcome};

/// What the client declares for one batch beside the caller's own scopes.
pub(crate) struct Declaration {
    /// Repositories the client declares: their replies are keyed by ids of
    /// which the request sends none.
    repos: Vec<String>,
    /// Number of the caller's own scopes, at the front of the table.
    own: usize,
}

impl Declaration {
    /// Whether `reply` refused a dictionary the client can declare anew, and
    /// `request` stored nothing. A function of the batch can be refused the same
    /// way, behind a write, and a rollback undoes no administrative operation.
    pub(crate) fn refused(
        &self,
        request: &DbRequest,
        reply: Result<&DbResponse, &ClientError>,
    ) -> bool {
        match reply {
            Err(error @ ClientError::Db { code, .. }) => {
                !self.repos.is_empty()
                    && code == "dictionary_mismatch"
                    && !error.is_outcome_unknown()
            }
            Ok(DbResponse::Batch { response } | DbResponse::TxBatch { response }) => {
                let effects = Effects::of(request);
                !self.repos.is_empty()
                    && response.transaction.as_ref().is_some_and(|tx| {
                        tx.reason.as_ref().is_some_and(|fault| {
                            fault.code == WireFaultCode::DictionaryMismatch
                                && effects.refused_with_scope_marker(
                                    Some(fault.code),
                                    false,
                                    fault.repo.is_some(),
                                ) == Outcome::NotApplied
                        })
                    })
                    && !effects.administers()
            }
            _ => false,
        }
    }
}

/// Refuse rules of a schema that was read, which hold field ids, outside the
/// dictionary they came from: another database or repository, or an incarnation
/// that `current` does not accept for the repository of the operation.
pub(crate) fn check_rule_origins(
    db: &str,
    request: &BatchRequest,
    current: impl Fn(&str, &[u8; 16]) -> bool,
) -> Result<(), ClientError> {
    let check = |repo: &str, rule: &FieldRuleDto| {
        let Some(origin) = rule.path.dictionary_origin() else {
            return Ok(());
        };
        if origin.database == db && origin.repo == repo && current(repo, &origin.incarnation) {
            return Ok(());
        }
        Err(ClientError::not_sent(format!(
            "typed schema rule belongs to repo {:?} in db {:?} at dictionary {:?}, not repo {:?} in db {:?}; use that scope or read the schema again",
            origin.repo, origin.database, origin.incarnation, repo, db
        )))
    };
    for visit in BatchTreeVisitor::new(&request.queries) {
        match &visit.entry.op {
            BatchOp::SetTableSchema(op) => {
                for rule in &op.schema {
                    check(&op.repo, rule)?;
                }
            }
            BatchOp::CreateTable(op) => {
                for rule in op.schema.iter().flatten() {
                    check(&op.repo, rule)?;
                }
            }
            BatchOp::AddSchemaRule(op) => check(&op.repo, &op.rule)?,
            _ => {}
        }
    }
    Ok(())
}

impl Client {
    /// Refuse, before anything is sent, a batch with field ids of a repository
    /// whose dictionary this client holds and the batch does not declare: a
    /// part of it was lowered and its scope was lost (a filter without
    /// `.scoped`, rules added by a plain `Batch` entry). The server would
    /// refuse it too, or read the ids against another dictionary. Rules of a
    /// schema that was read are held to the dictionary they came from, against
    /// the declared scope and the cache.
    pub(crate) fn check_declared(&self, request: &DbRequest) -> Result<(), ClientError> {
        let (DbRequest::Execute { db, batch, .. } | DbRequest::TxExecute { db, batch, .. }) =
            request
        else {
            return Ok(());
        };
        check_rule_origins(db, batch, |repo, incarnation| {
            batch
                .scopes
                .iter()
                .filter(|scope| scope.repo == repo)
                .all(|scope| scope.incarnation.as_slice() == incarnation)
                && self
                    .dictionary_cache()
                    .incarnation_of(db, repo)
                    .is_none_or(|cached| cached == *incarnation)
        })?;
        let lost = |repo: &str| {
            !batch.scopes.iter().any(|scope| scope.repo == repo)
                && self.dictionary_cache().incarnation_of(db, repo).is_some()
        };
        // The expressions are walked only when such a repository is addressed.
        if !addressed_repos(&batch.queries).into_iter().any(&lost) {
            return Ok(());
        }
        let Some(repo) = field_id_repos(&batch.queries)
            .into_iter()
            .filter(|repo| lost(repo))
            .min()
        else {
            return Ok(());
        };
        let op = field_id_op(&batch.queries, repo)
            .map(|slot| format!(" ops=[{}]", slot.0))
            .unwrap_or_default();
        Err(ClientError::Db {
            code: WireFaultCode::UnknownRepoScope.label().to_owned(),
            message: format!(
                "not sent: field ids of repo '{repo}' without its scope{op}; register the op \
                 with a Batch::try_* entry or declare the dictionary with Batch::scope_auto"
            ),
            fault: None,
            outcome: LostOutcome::NothingApplied,
        })
    }

    /// Declare the cached dictionaries of the repositories `batch` reads or
    /// subscribes to. A repository whose field ids the batch sends is left
    /// alone: only whoever lowered them knows their dictionary.
    pub(crate) fn declare_cached(&self, db: &str, batch: &mut BatchRequest) -> Declaration {
        let own = batch.scopes.len();
        let mut repos: Vec<String> = keyed_reply_repos(&batch.queries)
            .into_iter()
            .filter(|repo| !batch.scopes.iter().any(|scope| scope.repo == *repo))
            .map(str::to_owned)
            .collect();
        if !repos.is_empty() {
            let sent = field_id_repos(&batch.queries);
            repos.retain(|repo| !sent.contains(repo.as_str()));
        }
        // What is cached under a name the batch itself replaces is not sent.
        let retired = retired_dictionaries(db, batch);
        for repo in &repos {
            let replaced = retired
                .iter()
                .any(|(of, name)| of == db && name.as_ref().is_none_or(|name| name == repo));
            if !replaced {
                self.declare(db, repo, batch);
            }
        }
        Declaration { repos, own }
    }

    fn declare(&self, db: &str, repo: &str, batch: &mut BatchRequest) {
        if let Some(incarnation) = self.dictionary_cache().incarnation_of(db, repo) {
            batch.scopes.push(ScopeTable {
                repo: repo.to_owned(),
                incarnation: incarnation.to_vec(),
            });
        }
    }

    /// Fetch the declared dictionaries anew and declare them. `false`: there
    /// is nothing to declare and the refusal stands.
    pub(crate) async fn redeclare(
        &self,
        db: &str,
        batch: &mut BatchRequest,
        declaration: &Declaration,
    ) -> Result<bool, ClientError> {
        batch.scopes.truncate(declaration.own);
        let mut failed = None;
        for repo in &declaration.repos {
            self.forget_dictionary(db, repo);
            // Boxed to keep every request future small.
            match Box::pin(self.dump_repo(db, repo)).await {
                Ok(()) => self.declare(db, repo, batch),
                Err(error) => failed = Some(error),
            }
        }
        let declared = batch.scopes.len() > declaration.own;
        match failed {
            Some(error) if !declared => Err(error.refresh_failed()),
            _ => Ok(declared),
        }
    }

    /// Send `request`, declaring the dictionaries of what an `Execute` or
    /// `TxExecute` reads; sent once more after a `dictionary_mismatch`.
    ///
    /// cancel-safe: NO — a cancelled request may still have been applied.
    pub(crate) async fn roundtrip_declaring(
        &self,
        request: &mut DbRequest,
    ) -> Result<(DbResponse, Vec<CheckedSlot>), ClientError> {
        let (db, declaration) = match request {
            DbRequest::Execute { db, batch, .. } | DbRequest::TxExecute { db, batch, .. } => {
                let declaration = self.declare_cached(db, batch);
                (db.clone(), declaration)
            }
            _ => return self.roundtrip_with_grants(request).await,
        };
        let reply = self.roundtrip_with_grants(request).await;
        if !declaration.refused(request, reply.as_ref().map(|(response, _)| response)) {
            return reply;
        }
        let (DbRequest::Execute { batch, .. } | DbRequest::TxExecute { batch, .. }) = request
        else {
            return reply;
        };
        if !self.redeclare(&db, batch, &declaration).await? {
            return reply;
        }
        match self.roundtrip_with_grants(request).await {
            // The refusal released a transaction on a replaced repository.
            Err(ClientError::Db { code, .. }) if code == "tx_not_found" => reply,
            again => again,
        }
    }
}
