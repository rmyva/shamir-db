//! The one-call path: build by name, register unknown names, send, name the
//! reply.

use std::future::Future;

use shamir_collections::{TFxMap, TFxSet, TMap};
use shamir_query_builder::batch::Batch;
use shamir_query_types::batch::refusal::{Body, Effects};
use shamir_query_types::batch::{
    subscription_reserved_field, BatchOp, BatchRequest, BatchResponse, BatchTreeVisitor,
    TransactionAbortReason,
};
use shamir_query_types::read::query_result::QueryResultValue;
use shamir_query_types::read::receipts::SchemaReceiptDto;
use shamir_query_types::read::{
    FieldIdDictionaryOrigin, QueryRecord, QueryResult, ScopeTable, TypedReplyDto,
};
use shamir_query_types::wire::WireFault;

use super::batch::{NamedBatch, NamedReply, ReplyNames};
use super::learn::{analyze, Analysis, HISTORY_NAMES};
use super::scopes::{NameScopes, NamedBuildError, Resolution};
use crate::client::subscription::CheckedSlot;
use crate::error::ClientError;
use crate::interner_cache::naming::{pins_of, Absent, Declared, NamePlan, RepoNames};
use crate::{Client, LostOutcome};

/// A reply, its checked grants and the scope table that was sent.
type Sent = (BatchResponse, Vec<CheckedSlot>, Vec<ScopeTable>);

/// A lowered batch and what it was lowered by.
struct Built<T> {
    handles: T,
    request: BatchRequest,
    declared: Vec<Declared>,
    repos: TFxMap<String, Resolution>,
}

fn pin_schema_rules(response: &mut BatchResponse, db: &str, pinned: &[(String, [u8; 16])]) {
    for result in response.results.values_mut() {
        pin_schema_result(result, db, pinned);
    }
}

fn pin_schema_result(result: &mut QueryResult, db: &str, pinned: &[(String, [u8; 16])]) {
    for record in &mut result.records {
        let QueryRecord::TypedReply(reply) = record else {
            continue;
        };
        let TypedReplyDto::SchemaReceipt(SchemaReceiptDto::Get(receipt)) = reply.as_mut() else {
            continue;
        };
        let Some((_, incarnation)) = pinned.iter().find(|(repo, _)| repo == &receipt.repo) else {
            continue;
        };
        let origin = FieldIdDictionaryOrigin {
            database: db.to_owned(),
            repo: receipt.repo.clone(),
            incarnation: *incarnation,
        };
        for rule in &mut receipt.schema {
            rule.path.set_dictionary_origin(origin.clone());
        }
    }
    match &mut result.value {
        Some(QueryResultValue::SubBatch(children)) => {
            for child in children.values_mut() {
                pin_schema_result(child, db, pinned);
            }
        }
        Some(QueryResultValue::Loop(iterations)) => {
            for iteration in iterations {
                for child in iteration.values_mut() {
                    pin_schema_result(child, db, pinned);
                }
            }
        }
        _ => {}
    }
}

fn validate_typed_rules(
    request: &BatchRequest,
    db: &str,
    repos: Option<&TFxMap<String, Resolution>>,
) -> Result<(), ClientError> {
    let check = |repo: &str, rule: &shamir_query_types::admin::FieldRuleDto| {
        let Some(origin) = rule.path.dictionary_origin() else {
            return Ok(());
        };
        let same_scope = origin.database == db && origin.repo == repo;
        let same_incarnation = repos.is_none_or(|repos| {
            repos
                .get(repo)
                .and_then(|resolution| resolution.incarnation)
                == Some(origin.incarnation)
        });
        if same_scope && same_incarnation {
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
                if let Some(rules) = &op.schema {
                    for rule in rules {
                        check(&op.repo, rule)?;
                    }
                }
            }
            BatchOp::AddSchemaRule(op) => check(&op.repo, &op.rule)?,
            _ => {}
        }
    }
    Ok(())
}

/// A typed rule carries numeric ids. Receipt rules retain their origin, but a
/// caller may also pass a prebuilt DTO without that metadata; neither is safe
/// to lower again after `dictionary_mismatch`. Conservatively stop the retry
/// for any schema rule rather than treating an untagged id as freshly lowered.
fn has_typed_rule_ids(request: &BatchRequest) -> bool {
    BatchTreeVisitor::new(&request.queries).any(|visit| match &visit.entry.op {
        BatchOp::SetTableSchema(op) => !op.schema.is_empty(),
        BatchOp::CreateTable(op) => op.schema.as_ref().is_some_and(|rules| !rules.is_empty()),
        BatchOp::AddSchemaRule(_) => true,
        _ => false,
    })
}

/// A subscription is compiled once and lives on: a name no record has yet,
/// lowered to match nothing, would match nothing for good.
fn refuse_absent_subscription(request: &BatchRequest, absent: &Absent) -> Result<(), ClientError> {
    for visit in BatchTreeVisitor::new(&request.queries) {
        let BatchOp::Subscribe(op) = &visit.entry.op else {
            continue;
        };
        if let Some(id) = subscription_reserved_field(op) {
            let name = absent.get(&id.get()).map_or("?", String::as_str);
            return Err(ClientError::Db {
                code: "unknown_field".to_owned(),
                message: format!(
                    "field {name:?} cannot be used in a subscription: no record has it yet \
                     (write one record with it first, or subscribe as an account that may write)"
                ),
                fault: None,
                outcome: LostOutcome::NothingApplied,
            });
        }
    }
    Ok(())
}

impl Client {
    /// Send a batch written with field names and get its rows back keyed by
    /// names, in one call.
    ///
    /// `build` fills the batch; it takes the scope of each repository it names
    /// fields of from [`NameScopes::repo`]. The client learns the dictionaries,
    /// registers names nobody wrote yet (a read that may not register them
    /// matches nothing), lowers, sends and names the reply: field names for
    /// full rows, the declared alias or field name for projections, at every
    /// nesting depth; a `call` result is the single row of its alias. A row
    /// the server sends with a record id also carries it as `_id`.
    ///
    /// `build` runs once when the cache knows every name; otherwise it runs a
    /// second time after the names are learned. A `dictionary_mismatch` is
    /// retried once only when every field id was lowered in this pass and no
    /// stored call could have supplied stale ids. Typed schema rules carry
    /// numeric field ids and are pinned to their receipt's dictionary; they
    /// are not retried after a mismatch. Prebuilt typed DTOs have the same
    /// restriction. It must build the same batch every time.
    ///
    /// The message of a refused write also names its field paths
    /// (`fields=[..]`), by the dictionaries the batch declared.
    ///
    /// An error after the reply arrived (naming) means the batch did run.
    pub async fn execute_named<F, T>(
        &self,
        db: &str,
        build: F,
    ) -> Result<NamedReply<T>, ClientError>
    where
        F: Fn(&mut Batch, &NameScopes) -> Result<T, NamedBuildError>,
    {
        self.execute_named_via(db, build, |request| self.execute_declared(db, request))
            .await
    }

    /// [`Self::execute_named`] over `send`, which returns the reply, its grants
    /// and the scope table it sent.
    pub(crate) async fn execute_named_via<F, T, S, R>(
        &self,
        db: &str,
        build: F,
        send: S,
    ) -> Result<NamedReply<T>, ClientError>
    where
        F: Fn(&mut Batch, &NameScopes) -> Result<T, NamedBuildError>,
        S: Fn(BatchRequest) -> R,
        R: Future<Output = Result<Sent, ClientError>>,
    {
        let mut retried = false;
        loop {
            let NamedBatch {
                request,
                mut names,
                handles,
            } = self.prepare_named_attempt(db, &build, retried).await?;
            let has_typed_rule_ids = has_typed_rule_ids(&request);
            validate_typed_rules(&request, db, None)?;
            // Asked for only when the transaction was rolled back.
            let administers = request.transactional
                && Effects::of_batch(&Body::of(&request), false).administers();
            match send(request).await {
                Err(error) => {
                    let (code, outer_scope_fence) = match &error {
                        ClientError::Db { code, fault, .. } => (
                            code.as_str(),
                            fault.as_ref().is_some_and(|fault| {
                                fault.code
                                    == shamir_query_types::wire::WireFaultCode::DictionaryMismatch
                                    && fault.repo.is_some()
                            }),
                        ),
                        _ => ("", false),
                    };
                    let mismatch = code == "dictionary_mismatch" && outer_scope_fence;
                    if mismatch || code == "unknown_field_id" {
                        self.forget_reply_repos(&names);
                    }
                    if !mismatch || retried || error.is_outcome_unknown() || has_typed_rule_ids {
                        return Err(self.with_field_names(&names, error).await);
                    }
                }
                Ok((response, grants, scopes)) => {
                    names.pinned = pins_of(&scopes);
                    let mismatch = response.transaction.as_ref().is_some_and(|tx| {
                        tx.abort_reason() == Some(TransactionAbortReason::DictionaryMismatch)
                            && tx.reason.as_ref().is_some_and(|fault| {
                                fault.code
                                    == shamir_query_types::wire::WireFaultCode::DictionaryMismatch
                                    && fault.repo.is_some()
                            })
                    });
                    if mismatch {
                        self.forget_reply_repos(&names);
                    }
                    if !mismatch || retried || administers || has_typed_rule_ids {
                        let response = self.name_reply(&names, response).await?;
                        return Ok(NamedReply {
                            response,
                            grants,
                            handles,
                            names,
                        });
                    }
                }
            }
            retried = true;
        }
    }

    /// Lower a batch written with field names without sending it: the first
    /// half of [`Self::execute_named`], for another send path.
    pub async fn prepare_named<F, T>(
        &self,
        db: &str,
        build: F,
    ) -> Result<NamedBatch<T>, ClientError>
    where
        F: Fn(&mut Batch, &NameScopes) -> Result<T, NamedBuildError>,
    {
        self.prepare_named_attempt(db, build, false).await
    }

    async fn prepare_named_attempt<F, T>(
        &self,
        db: &str,
        build: F,
        after_refusal: bool,
    ) -> Result<NamedBatch<T>, ClientError>
    where
        F: Fn(&mut Batch, &NameScopes) -> Result<T, NamedBuildError>,
    {
        // The first pass lowers from the cache; only what it could not lower
        // is learned and built again.
        let (analysis, wanted, ready) = {
            let scopes = self.probing_scopes(db);
            let (handles, request) = scopes.build(&build)?;
            let analysis = analyze(&request);
            for repo in &analysis.row_repos {
                scopes.require(repo, None);
            }
            for repo in &analysis.history {
                for name in HISTORY_NAMES {
                    scopes.require(repo, Some(name));
                }
            }
            let wanted = scopes.collected();
            let ready = scopes
                .resolved()
                .filter(|_| analysis.created.is_empty())
                .map(|repos| Built {
                    handles,
                    request,
                    declared: scopes.declared(),
                    repos,
                });
            (analysis, wanted, ready)
        };
        let Built {
            handles,
            mut request,
            declared,
            repos,
        } = match ready {
            Some(built) => built,
            None => {
                let repos = self
                    .learn_names(db, &analysis, &wanted, after_refusal)
                    .await?;
                let scopes = NameScopes::resolving(repos.clone());
                let (handles, request) = scopes.build(&build)?;
                let declared = scopes.declared();
                Built {
                    handles,
                    request,
                    declared,
                    repos,
                }
            }
        };

        validate_typed_rules(&request, db, Some(&repos))?;

        let absent: Absent = repos
            .values()
            .flat_map(|repo| repo.absent.iter().map(|(name, id)| (*id, name.clone())))
            .collect();
        let tables: Vec<ScopeTable> = repos
            .iter()
            .filter_map(|(repo, resolution)| {
                resolution.incarnation.map(|incarnation| ScopeTable {
                    repo: repo.clone(),
                    incarnation: incarnation.to_vec(),
                })
            })
            .collect();

        request
            .scopes
            .retain(|own| !tables.iter().any(|table| table.repo == own.repo));
        request.scopes.extend(tables);
        refuse_absent_subscription(&request, &absent)?;
        let names = self.reply_names(db, &request, NamePlan::of(&request, &declared)?, absent)?;
        Ok(NamedBatch {
            request,
            names,
            handles,
        })
    }

    /// Learn every name of `wanted`, per repository.
    async fn learn_names(
        &self,
        db: &str,
        analysis: &Analysis,
        wanted: &TMap<String, Vec<String>>,
        after_refusal: bool,
    ) -> Result<TFxMap<String, Resolution>, ClientError> {
        // A repository that is new under its name cannot own what is cached
        // there.
        for repo in &analysis.created {
            self.forget_dictionary(db, repo);
        }
        let mut next_absent = u64::MAX;
        let mut repos = TFxMap::default();
        for (repo, names) in wanted {
            if analysis.created.contains(repo) {
                if !names.is_empty() {
                    return Err(ClientError::not_sent(format!(
                        "repository {repo:?} is created by this batch or renamed to this name, so its field names cannot be lowered yet: name them in a later batch"
                    )));
                }
                continue;
            }
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            match self
                .learn_repo(db, repo, &names, analysis.reads_only, &mut next_absent)
                .await
            {
                Ok(resolution) => {
                    repos.insert(repo.clone(), resolution);
                }
                // Nothing to lower here: the server gives its own verdict.
                Err(_) if names.is_empty() => {}
                Err(error) => {
                    return Err(if after_refusal {
                        error.refresh_failed()
                    } else {
                        error.before_sending()
                    });
                }
            }
        }
        Ok(repos)
    }

    /// Name the reply to [`NamedBatch::request`].
    pub async fn name_response<T>(
        &self,
        batch: &NamedBatch<T>,
        response: BatchResponse,
    ) -> Result<BatchResponse, ClientError> {
        self.name_reply(&batch.names, response).await
    }

    /// Send an already lowered batch and return its rows keyed by names.
    ///
    /// It registers nothing: the batch carries field ids already. To write by
    /// name use [`Self::execute_named`], which also keeps declared aliases
    /// (here a projected column gets its default label).
    pub async fn execute_with_touch(
        &self,
        db: &str,
        batch: BatchRequest,
    ) -> Result<BatchResponse, ClientError> {
        let plan = NamePlan::of(&batch, &[])?;
        let mut names = self.reply_names(db, &batch, plan, Absent::default())?;
        let (response, _, scopes) = match self.execute_declared(db, batch).await {
            Ok(sent) => sent,
            Err(error) => return Err(self.with_field_names(&names, error).await),
        };
        names.pinned = pins_of(&scopes);
        self.name_reply(&names, response).await
    }

    /// The names of the field path of `fault`, a refusal in `reply` (the
    /// reason of an aborted transaction, or one of its nested faults), by the
    /// dictionary the batch declared for the fault's scope slot. `None` when
    /// that dictionary no longer is the cached one or cannot spell every id.
    pub async fn refused_field_names<T>(
        &self,
        reply: &NamedReply<T>,
        fault: &WireFault,
    ) -> Option<Vec<String>> {
        self.declared_field_names(&reply.names, fault).await
    }

    async fn declared_field_names(
        &self,
        names: &ReplyNames,
        fault: &WireFault,
    ) -> Option<Vec<String>> {
        let repo = names.scope_repos.get(usize::try_from(fault.repo?).ok()?)?;
        let path = fault.path.as_ref()?;
        let (_, pinned) = names.pinned.iter().find(|(name, _)| name == repo)?;
        let spell = || -> Option<Vec<String>> {
            let cached = self.dictionary_cache().incarnation_of(&names.db, repo);
            if cached != Some(*pinned) {
                return None;
            }
            let known = RepoNames::of(self, &names.db, repo);
            path.segments()
                .iter()
                .map(|id| known.name_of(id.get()))
                .collect()
        };
        if let Some(spelled) = spell() {
            return Some(spelled);
        }
        // A rule's path can name a field another writer registered.
        self.refresh_once(&names.db, repo).await.ok()?;
        spell()
    }

    /// `error` with the field paths of its write refusals named in the message.
    async fn with_field_names(&self, names: &ReplyNames, error: ClientError) -> ClientError {
        let mut paths = Vec::new();
        for fault in error.field_faults().to_vec() {
            if let Some(path) = self.declared_field_names(names, &fault).await {
                paths.push(path.join("."));
            }
        }
        match error {
            ClientError::Db {
                code,
                message,
                fault,
                outcome,
            } if !paths.is_empty() => ClientError::Db {
                code,
                message: format!("{message} fields=[{}]", paths.join(",")),
                fault,
                outcome,
            },
            other => other,
        }
    }

    /// Collect what naming needs and refuse clashing labels before the send.
    fn reply_names(
        &self,
        db: &str,
        request: &BatchRequest,
        plan: NamePlan,
        absent: Absent,
    ) -> Result<ReplyNames, ClientError> {
        let mut repos = TFxSet::default();
        plan.collect_repos(&mut repos);
        let names = ReplyNames {
            db: db.to_owned(),
            repos: repos.into_iter().collect(),
            scope_repos: request.scopes.iter().map(|t| t.repo.clone()).collect(),
            pinned: pins_of(&request.scopes),
            absent,
            plan,
        };
        self.naming(db, &names.repos, &names.scope_repos, &names.absent)
            .check_labels(&names.plan)
            .map_err(ClientError::before_sending)?;
        Ok(names)
    }

    async fn name_reply(
        &self,
        names: &ReplyNames,
        mut response: BatchResponse,
    ) -> Result<BatchResponse, ClientError> {
        let results = self
            .name_with(
                &names.db,
                &names.repos,
                &names.scope_repos,
                &names.absent,
                &names.pinned,
                |naming| naming.results(&names.plan, &response.results),
            )
            .await?;
        response.results = results;
        pin_schema_rules(&mut response, &names.db, &names.pinned);
        Ok(response)
    }

    fn forget_reply_repos(&self, names: &ReplyNames) {
        for repo in names.repos.iter().chain(&names.scope_repos) {
            self.forget_dictionary(&names.db, repo);
        }
    }
}
