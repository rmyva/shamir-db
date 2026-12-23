//! The fenced operation runner of the application-schema APPLY arm
//! (release-1 R1c step 2b-3a/2b-3b, design §4.1–§4.3): per-operation journal
//! intent → one bounded effect → exact postcondition → completion, then
//! end-state verification, the durable `applied` event, and fence release.
//! On a resume run, a reconcile pass first classifies each operation index
//! from the durable journal and finishes what the previous runner already
//! proved, without re-running completed work. Admission lives in `apply.rs`;
//! the journal append / error mapping / wire encoding live in
//! `apply_journal.rs`. A read-only CheckFunction runs before its intent.

use crate::query::admin::{
    AddSchemaRuleOp, CreateIndexOp, CreateTableOp, DropIndexOp, DropTableOp, RemoveSchemaRuleOp,
    SetTableSchemaOp,
};
use crate::query::batch::{BatchError, BatchOp};
use crate::query::read::QueryResult;
use crate::shamir_db::shamir_db::ValidatorRenameMigration;
use crate::shamir_db::system_store::{
    split_carried, DatabaseIdentity, JournalEventKind, SchemaMigrationContext, SchemaMigrationStep,
};
use shamir_query_types::admin::types::schema_migration::{
    SchemaMigrationBody, SchemaMigrationMetadata, SchemaMigrationOp, SchemaMigrationSubmission,
};
use shamir_types::core::own_frame::on_heap;

use super::super::super::admin_dispatch::ShamirAdminExecutor;
use super::super::super::rule_admission::with_journaled_rules;
use super::super::fence::SchemaMigrationGateGuard;
use super::super::function_family::{admission, execution, reconcile};
use super::super::plan::{coded, map_store_error};
use super::apply_journal::{
    append_step, applied_value, durability_error, plain, record_in_doubt,
    record_postcondition_failure, JournalRef,
};

use super::effects::ddl_postconditions::{
    self, index_exists, same_rule, same_rules, stored_rules, table_exists,
};
use super::effects::refusal;
use super::effects::stop::{
    access_denied, carry_operation, preserve_family_denial, refused_before_running,
    refused_or_in_doubt, Stop,
};
use super::effects::verify::verify_postcondition;

/// Parameter bundle for one fenced run: the runner takes this single struct
/// instead of a long argument list (rust-guard: no new `#[allow]`).
pub(super) struct FencedRun<'a> {
    pub(super) executor: &'a ShamirAdminExecutor,
    pub(super) serving: DatabaseIdentity,
    pub(super) db: &'a str,
    pub(super) submission: &'a SchemaMigrationSubmission,
    pub(super) body: &'a SchemaMigrationBody,
    pub(super) protocol_version: u16,
    pub(super) generation: u64,
    /// Resume (recovery-fence takeover) run: reconcile from the journal
    /// before executing anything new (R1c step 2b-3b).
    pub(super) resume: bool,
    pub(super) context: &'a SchemaMigrationContext,
    /// Brief 84 item 3: the validator-rename migration capability from the
    /// step-10 preflight (`None` without RenameValidator); held for the
    /// whole run and threaded through `JournalRef` as the
    /// `RenameValidator` gate-ownership proof.
    pub(super) rename: Option<ValidatorRenameMigration<'a>>,
    /// The pre-states of the leading operations a refused run of this ordinal
    /// already applied: recorded, not run again.
    pub(super) carried: &'a [Option<String>],
}

/// The fenced run: converts the reserved in-process gate into the live gate
/// for the whole run and into an in-doubt marker on error or cancellation.
/// Only a durable fence release, of an applied or of a cleanly refused run,
/// clears the live gate.
pub(super) async fn run_operations(
    run: FencedRun<'_>,
    mut gate: SchemaMigrationGateGuard<'_>,
) -> Result<QueryResult, BatchError> {
    gate.hold(run.generation);
    match with_journaled_rules(run.resume, on_heap(|| run_operations_fenced(run))).await {
        Ok(result) => {
            gate.mark_succeeded();
            Ok(result)
        }
        Err(Stop::Released(error)) => {
            gate.mark_succeeded();
            Err(error)
        }
        Err(Stop::Fenced(error)) => Err(error),
    }
}

/// The fenced run body, called with the in-process gate already held: per
/// operation persist intent → execute one bounded DDL → verify the exact
/// postcondition → persist completion; then end-state verification, durable
/// `applied`, and fence release. A step refused and proven to have changed
/// nothing ends the run with its own code; on any other mid-flight failure the
/// journal is left resumable (intent without completion, or an in-doubt event)
/// and the failure is reported with the stable §5.3 code — never `applied`
/// from in-memory state.
async fn run_operations_fenced(run: FencedRun<'_>) -> Result<QueryResult, Stop> {
    let FencedRun {
        executor,
        serving,
        db,
        submission,
        body,
        protocol_version,
        generation,
        resume,
        context,
        rename,
        carried,
    } = run;
    let store = executor.shamir.system_store();
    let metadata = &submission.metadata;
    let checksum = submission.checksum;
    let journal = JournalRef {
        serving,
        metadata,
        checksum,
        generation,
        context,
        rename: rename.as_ref(),
    };
    // After the first durable intent, a later journal failure means an
    // effect may already have occurred → in doubt, never plain unavailability.
    let mut intents_durable = false;

    // Resume reconcile (§4.2): classify every operation index from the
    // durable journal rows BEFORE running anything new. The classify pass
    // is its own function, not part of the per-operation future.
    let mut states = if resume {
        on_heap(|| classify_resume(executor, serving, metadata, checksum, body.operations.len()))
            .await?
    } else {
        vec![OperationProgress::default(); body.operations.len()]
    };
    // Where the operations a resumed run had finished end; the one after them
    // may have taken effect too.
    let finished = states
        .iter()
        .take_while(|state| matches!(state.state, JournalOpState::Completed))
        .count();
    let interrupted = states
        .get(finished)
        .is_some_and(|state| matches!(state.state, JournalOpState::IntentPending));

    for (position, (operation, progress)) in body.operations.iter().zip(&mut states).enumerate() {
        let index = u32::try_from(position).map_err(|_| {
            coded(
                "schema_migration_gap",
                "operation index overflow".to_string(),
            )
        })?;

        let step = (index, body.operations.len());
        // A carried operation is never executed, and is judged with the
        // carried operations after it, wherever the journal stopped.
        let to_carry = carried
            .get(position)
            .filter(|_| !matches!(progress.state, JournalOpState::Completed));
        if let Some(recorded) = to_carry {
            let later = body.operations.get(position + 1..carried.len());
            let announce = matches!(progress.state, JournalOpState::NotStarted);
            let carry = (
                recorded.as_deref(),
                later.unwrap_or_default(),
                announce.then_some(carried.len()),
            );
            intents_durable = true;
            let (intent, completion) =
                on_heap(|| carry_operation(executor, db, &journal, operation, step, carry)).await?;
            progress.intent = intent;
            progress.completion = Some(completion);
        } else if !matches!(progress.state, JournalOpState::NotStarted) {
            // Check/reconcile existing journal work before executing a new effect.
            intents_durable = true;
            let after = position + 1;
            // Carried operations are in effect whether or not journaled yet.
            let ran = body.operations.get(after..finished.max(carried.len()));
            let with_interrupted = body
                .operations
                .get(after..=finished)
                .filter(|_| interrupted && finished >= carried.len());
            let later = (ran.unwrap_or_default(), with_interrupted);
            progress.completion = Some(
                on_heap(|| {
                    resume_operation(executor, db, &journal, operation, step, progress, later)
                })
                .await?,
            );
        } else {
            let (intent, completion) = on_heap(|| {
                run_operation(
                    executor,
                    db,
                    &journal,
                    operation,
                    step,
                    &mut intents_durable,
                )
            })
            .await?;
            progress.intent = intent;
            progress.completion = Some(completion);
        }
    }

    // Each effect is looked for where the operations after it left it.
    for (position, (operation, progress)) in body.operations.iter().zip(&states).enumerate() {
        let later = body.operations.get(position + 1..).unwrap_or_default();
        on_heap(|| verify_completed(executor, db, operation, progress, later)).await?;
    }

    // Durable `applied` — only after all completions and final checks.
    let applied_event = on_heap(|| {
        append_step(
            executor,
            &journal,
            SchemaMigrationStep {
                kind: JournalEventKind::Applied,
                operation_index: None,
                evidence: Some(format!(
                    "operations={}; end-state verified",
                    body.operations.len()
                )),
            },
        )
    })
    .await
    .map_err(|error| durability_error(error, intents_durable))?;

    // Release the durable fence through the step-2a API (it appends the
    // FenceReleased event and CASes the control record to `released`).
    on_heap(|| {
        store.release_schema_migration_fence(
            serving,
            generation,
            metadata.clone(),
            checksum,
            context,
        )
    })
    .await
    .map_err(|error| durability_error(error, intents_durable))?;

    Ok(applied_value(
        protocol_version,
        metadata.id.clone(),
        metadata.ordinal,
        checksum,
        applied_event.timestamp_unix_micros,
        generation,
    ))
}

/// Recheck the exact effect of a completed operation without replay.
async fn verify_completed(
    executor: &ShamirAdminExecutor,
    db: &str,
    operation: &SchemaMigrationOp,
    progress: &OperationProgress,
    later: &[SchemaMigrationOp],
) -> Result<String, BatchError> {
    let observed = on_heap(|| {
        verify_postcondition(
            executor,
            db,
            operation,
            true,
            progress.intent.as_deref(),
            later,
        )
    })
    .await?;
    if admission::is_function_family(operation)
        && progress.completion.as_deref() != Some(observed.as_str())
    {
        return Err(coded(
            "schema_migration_postcondition_failed",
            "function-family completion evidence no longer matches".to_string(),
        ));
    }
    Ok(observed)
}

/// Resume reconcile of ONE operation index (design 4.2 restart cases).
/// `later` are the operations that ran after it, without and with the one the
/// run was interrupted in.
async fn resume_operation(
    executor: &ShamirAdminExecutor,
    db: &str,
    journal: &JournalRef<'_>,
    operation: &SchemaMigrationOp,
    step: (u32, usize),
    progress: &OperationProgress,
    later: (&[SchemaMigrationOp], Option<&[SchemaMigrationOp]>),
) -> Result<String, Stop> {
    let (index, _) = step;
    let intent_evidence = progress.intent.as_deref();
    match progress.state {
        JournalOpState::Completed => {
            let (ran, with_interrupted) = later;
            let mut verified =
                on_heap(|| verify_completed(executor, db, operation, progress, ran)).await;
            if let (true, Some(later)) = (verified.is_err(), with_interrupted) {
                verified =
                    on_heap(|| verify_completed(executor, db, operation, progress, later)).await;
            }
            Ok(verified.map_err(|error| {
                if admission::is_function_family(operation) && access_denied(&error) {
                    return error;
                }
                coded(
                    "schema_migration_postcondition_failed",
                    format!(
                        "operation {index} is durably completed but its postcondition \
                             no longer holds: {error}"
                    ),
                )
            })?)
        }
        JournalOpState::IntentPending => {
            let outcome = on_heap(|| {
                reconcile_pending(executor, db, journal, operation, index, intent_evidence)
            })
            .await?;
            let evidence = match outcome {
                ReconcileOutcome::AlreadyApplied(evidence) => evidence,
                ReconcileOutcome::ExecuteOnce(created_from_absent) => {
                    let before = on_heap(|| refusal::capture(executor, operation)).await;
                    if let Err(error) =
                        on_heap(|| execute_operation(executor, journal.rename, operation)).await
                    {
                        let what = "failed while finishing a resume execution";
                        let before = before.ok().flatten();
                        return Err(on_heap(|| {
                            refused_or_in_doubt(
                                executor,
                                journal,
                                operation,
                                step,
                                (before.as_ref(), what),
                                error,
                            )
                        })
                        .await);
                    }
                    let verified = on_heap(|| {
                        verify_postcondition(
                            executor,
                            db,
                            operation,
                            created_from_absent,
                            intent_evidence,
                            &[],
                        )
                    })
                    .await;
                    match verified {
                        Ok(evidence) => evidence,
                        Err(error) => {
                            let evidence = format!(
                                "operation {index} postcondition failed during resume: {error}"
                            );
                            let failure = on_heap(|| {
                                record_postcondition_failure(executor, journal, index, evidence)
                            })
                            .await;
                            return Err(preserve_family_denial(operation, error, failure).into());
                        }
                    }
                }
            };
            let completion = SchemaMigrationStep {
                kind: JournalEventKind::OperationComplete,
                operation_index: Some(index),
                evidence: Some(evidence.clone()),
            };
            on_heap(|| append_step(executor, journal, completion))
                .await
                .map_err(|error| durability_error(error, true))?;
            Ok(evidence)
        }
        JournalOpState::NotStarted => {
            Err(plain("cannot resume an unstarted operation".to_string()).into())
        }
    }
}

/// The normal path of ONE operation: intent, one bounded DDL, exact
/// postcondition, completion (design 4.1).
async fn run_operation(
    executor: &ShamirAdminExecutor,
    db: &str,
    journal: &JournalRef<'_>,
    operation: &SchemaMigrationOp,
    step: (u32, usize),
    intents_durable: &mut bool,
) -> Result<(Option<String>, String), Stop> {
    let (index, _) = step;
    let ordered_check = matches!(operation, SchemaMigrationOp::CheckFunction(_));
    if ordered_check {
        // Runs through the function-family dispatcher, before its intent.
        let check = admission::family_batch_op(operation)
            .ok_or_else(|| plain("unsupported migration operation".to_string()))?;
        if let Err(error) = on_heap(|| execution::execute(executor, &check)).await {
            return Err(on_heap(|| {
                refused_before_running(executor, journal, operation, step, error)
            })
            .await);
        }
    }
    // Create postconditions need the pre-image: a pre-existing object is a
    // conflict (4.2), never an `if_not_exists` success. The pre-image is
    // recorded in the intent evidence so a later resume can decide the
    // restart case (R1c step 2b-3b).
    let created_from_absent = match operation {
        SchemaMigrationOp::CreateTable(op) => {
            !table_exists(&executor.shamir, db, &op.repo, &op.create_table)
        }
        SchemaMigrationOp::CreateIndex(op) => {
            !on_heap(|| index_exists(executor, &op.repo, &op.table, &op.create_index)).await?
        }
        _ => true,
    };
    let captured = on_heap(|| intent_evidence(executor, operation, created_from_absent)).await;
    let intent_evidence = match captured {
        Ok(evidence) => evidence,
        Err(error) => {
            return Err(on_heap(|| {
                refused_before_running(executor, journal, operation, step, error)
            })
            .await);
        }
    };

    // Persist + sync the operation intent BEFORE any effect (4.1). After the
    // first durable intent a later journal failure means an effect may
    // already have occurred: in doubt, never plain unavailability.
    on_heap(|| {
        append_step(
            executor,
            journal,
            SchemaMigrationStep {
                kind: JournalEventKind::OperationIntent,
                operation_index: Some(index),
                evidence: intent_evidence.clone(),
            },
        )
    })
    .await
    .map_err(|error| durability_error(error, *intents_durable))?;
    *intents_durable = true;

    // Execute exactly one bounded DDL operation through the EXISTING handler
    // paths: existing validation, per-target authorization and HMAC gates
    // apply unchanged.
    let before = on_heap(|| refusal::capture(executor, operation)).await;
    let execution = if ordered_check {
        Ok(())
    } else {
        on_heap(|| execute_operation(executor, journal.rename, operation)).await
    };
    if let Err(error) = execution {
        let what = "failed before its postcondition";
        let before = before.ok().flatten();
        return Err(on_heap(|| {
            refused_or_in_doubt(
                executor,
                journal,
                operation,
                step,
                (before.as_ref(), what),
                error,
            )
        })
        .await);
    }

    // Verify the exact postcondition; a failure records no completion.
    let evidence = match on_heap(|| {
        verify_postcondition(
            executor,
            db,
            operation,
            created_from_absent,
            intent_evidence.as_deref(),
            &[],
        )
    })
    .await
    {
        Ok(evidence) => evidence,
        Err(error) => {
            let failure = on_heap(|| {
                record_postcondition_failure(
                    executor,
                    journal,
                    index,
                    format!("operation {index} postcondition failed: {error}"),
                )
            })
            .await;
            return Err(preserve_family_denial(operation, error, failure).into());
        }
    };

    // Persist + sync the operation completion only after the observed
    // postcondition (never record complete before it is observed).
    on_heap(|| {
        append_step(
            executor,
            journal,
            SchemaMigrationStep {
                kind: JournalEventKind::OperationComplete,
                operation_index: Some(index),
                evidence: Some(evidence.clone()),
            },
        )
    })
    .await
    .map_err(|error| durability_error(error, *intents_durable))?;
    Ok((intent_evidence, evidence))
}

/// The pre-state recorded in the operation intent (resume reconcile): the
/// create token for tables and indexes, registration fingerprints for the
/// function family. Its own future so the runner frame stays small.
async fn intent_evidence(
    executor: &ShamirAdminExecutor,
    operation: &SchemaMigrationOp,
    created_from_absent: bool,
) -> Result<Option<String>, BatchError> {
    Ok(match operation {
        SchemaMigrationOp::CreateTable(_) | SchemaMigrationOp::CreateIndex(_) => {
            Some(if created_from_absent {
                "pre_state=absent".to_string()
            } else {
                "pre_state=present".to_string()
            })
        }
        _ if admission::is_function_family(operation) => {
            Some(on_heap(|| reconcile::capture_intent(executor, operation)).await?)
        }
        _ => None,
    })
}

/// Execute exactly one bounded DDL operation by delegating to the existing
/// admin DDL handler — no DDL is reimplemented here. Each handler future is
/// built by `on_heap`, so this poll frame never holds it.
async fn execute_operation(
    executor: &ShamirAdminExecutor,
    rename: Option<&ValidatorRenameMigration<'_>>,
    operation: &SchemaMigrationOp,
) -> Result<(), BatchError> {
    match operation {
        SchemaMigrationOp::CreateTable(op) => {
            let op: &CreateTableOp = op;
            on_heap(|| executor.handle_create_table(op)).await?;
        }
        SchemaMigrationOp::DropTable(op) => {
            let op: &DropTableOp = op;
            on_heap(|| executor.handle_drop_table(op)).await?;
        }
        SchemaMigrationOp::RenameTable(op) => {
            let op = BatchOp::RenameTable((**op).clone());
            on_heap(|| executor.handle_rename_table(&op)).await?;
        }
        SchemaMigrationOp::CreateIndex(op) => {
            let op: &CreateIndexOp = op;
            on_heap(|| executor.handle_create_index(op)).await?;
        }
        SchemaMigrationOp::DropIndex(op) => {
            let op: &DropIndexOp = op;
            on_heap(|| executor.handle_drop_index(op)).await?;
        }
        SchemaMigrationOp::RenameIndex(op) => {
            let op = BatchOp::RenameIndex((**op).clone());
            on_heap(|| executor.handle_rename_index(&op)).await?;
        }
        SchemaMigrationOp::SetTableSchema(op) => {
            let op: &SetTableSchemaOp = op;
            on_heap(|| executor.handle_set_table_schema(op)).await?;
        }
        SchemaMigrationOp::AddSchemaRule(op) => {
            let op: &AddSchemaRuleOp = op;
            on_heap(|| executor.handle_add_schema_rule(op)).await?;
        }
        SchemaMigrationOp::RemoveSchemaRule(op) => {
            let op: &RemoveSchemaRuleOp = op;
            on_heap(|| executor.handle_remove_schema_rule(op)).await?;
        }
        _ => {
            // Admission also rejects bind. Keep replay fail-closed even if an
            // intent was written by older code or constructed directly.
            admission::validate_binding_scope(&executor.db_name, operation)?;
            admission::defer_bind(operation)?;
            // A replay is still an execution and must check the actual
            // source ACL, not the destination authorization used for proof.
            on_heap(|| admission::authorize_family_operation(executor, operation)).await?;
            let op = admission::family_batch_op(operation)
                .ok_or_else(|| plain("unsupported migration operation".to_string()))?;
            on_heap(|| execution::execute_with_rename(executor, &op, rename)).await?;
        }
    }
    Ok(())
}

// ── resume reconcile (§4.2 restart cases, R1c step 2b-3b, DDL subset) ──────

/// How far the previous runner got for one operation index, read from the
/// durable journal event rows.
#[derive(Clone, Copy, Default)]
enum JournalOpState {
    /// No intent, no completion: run through the normal path.
    #[default]
    NotStarted,
    /// Durable intent without completion (§4.2 case 2).
    IntentPending,
    /// Durable OperationComplete: never re-run, only re-verify.
    Completed,
}

#[derive(Clone, Default)]
struct OperationProgress {
    state: JournalOpState,
    intent: Option<String>,
    completion: Option<String>,
}

/// What the reconcile pass decided for one pending intent.
enum ReconcileOutcome {
    /// The desired state is proven durable: append the completion with this
    /// evidence WITHOUT replaying the DDL.
    AlreadyApplied(String),
    /// Proven not taken effect (or provably idempotent): execute exactly
    /// once under the new fence; the bool is `created_from_absent` for the
    /// create postconditions.
    ExecuteOnce(bool),
}

/// Classify every operation index of the submitted body from the durable
/// journal rows of this migration. Its own function, not part of the
/// per-operation future (keeps the runner's state machine small).
async fn classify_resume(
    executor: &ShamirAdminExecutor,
    serving: DatabaseIdentity,
    metadata: &SchemaMigrationMetadata,
    checksum: [u8; 32],
    operation_count: usize,
) -> Result<Vec<OperationProgress>, BatchError> {
    let store = executor.shamir.system_store();
    let history = on_heap(|| store.read_schema_migration_history(serving))
        .await
        .map_err(map_store_error)?;
    let mut states = vec![OperationProgress::default(); operation_count];
    // This run only: a refused one of the same body recorded the same indexes.
    for event in history.current_run() {
        if event.migration.id != metadata.id || event.checksum != checksum {
            continue;
        }
        let Some(index) = event.operation_index else {
            continue;
        };
        let position = usize::try_from(index).map_err(|_| {
            coded(
                "schema_migration_gap",
                "operation index overflow".to_string(),
            )
        })?;
        let Some(state) = states.get_mut(position) else {
            return Err(coded(
                "schema_migration_gap",
                format!("journal records operation index {index} beyond the migration body"),
            ));
        };
        match event.kind {
            JournalEventKind::OperationIntent => {
                state.state = JournalOpState::IntentPending;
                let (_, pre_state) = split_carried(event.evidence.as_deref());
                state.intent = pre_state.map(str::to_owned);
                state.completion = None;
            }
            JournalEventKind::OperationComplete => {
                state.state = JournalOpState::Completed;
                state.completion.clone_from(&event.evidence);
            }
            _ => {}
        }
    }
    Ok(states)
}

/// Reconcile decision table for ONE durable intent without completion
/// (§4.2 case 2), per operation kind. Every decision is proven from the
/// stored objects, never guessed; anything unprovable is recorded in doubt
/// (blocking every later operation) instead:
///
/// | kind              | observed state                          | decision |
/// |-------------------|-----------------------------------------|----------|
/// | Create table/index| intent `pre_state=absent`, still absent | execute once, verify, complete |
/// | Create table/index| intent `pre_state=absent`, now present  | the fence blocked every other writer since the intent, so the object is this operation's effect: the normal postcondition verifies → complete WITHOUT replay; it does not hold → in doubt |
/// | Create table/index| intent `pre_state=present`              | absent → execute once; present → in doubt (conflict) |
/// | Create table/index| no recorded pre-state (legacy intent)   | in doubt (never guess) |
/// | Drop table/index  | absent                                  | complete WITHOUT replay |
/// | Drop table/index  | present                                 | execute once (proven not applied), verify, complete |
/// | Rename table/index| source absent AND destination present   | complete WITHOUT replay (proven applied) |
/// | Rename table/index| source present AND destination absent   | execute once, verify, complete |
/// | Rename table/index| both present or both absent             | in doubt, naming the operation index |
/// | SetTableSchema    | stored rules already equal the target   | complete WITHOUT replay |
/// | SetTableSchema    | not equal                               | execute once — exact-equality verification makes one execution idempotent, so execute-once is chosen over guessing |
/// | AddSchemaRule     | rule contained                          | complete WITHOUT replay |
/// | AddSchemaRule     | rule absent                             | execute once |
/// | RemoveSchemaRule  | path absent                             | complete WITHOUT replay |
/// | RemoveSchemaRule  | path present                            | execute once |
/// | Function/validator registration | exact target effect proven against intent | complete without replay |
/// | Function/validator registration | exact pre-state still holds | execute once through normal authorization |
/// | Rename | source absent, destination matches source fingerprint and destination write is authorized | complete without replay |
/// | Binding | exact binding state (bind execution remains deferred) | reconcile without guessing |
/// | CheckFunction | no catalogue effect | rerun read-only check if pending |
///
/// A missing rename source cannot authorize an execution. Reconciliation
/// can only accept the proven destination effect, with destination authority;
/// if it must execute the rename, normal source authorization still applies.
async fn reconcile_pending(
    executor: &ShamirAdminExecutor,
    db: &str,
    journal: &JournalRef<'_>,
    operation: &SchemaMigrationOp,
    index: u32,
    intent_evidence: Option<&str>,
) -> Result<ReconcileOutcome, BatchError> {
    let doubt = |reason: String| {
        let evidence = format!("operation {index} is unresolved after restart: {reason}");
        on_heap(|| record_in_doubt(executor, journal, index, evidence))
    };
    match operation {
        SchemaMigrationOp::CreateTable(op) => match intent_evidence {
            Some("pre_state=absent") => {
                if table_exists(&executor.shamir, db, &op.repo, &op.create_table) {
                    // Absent at intent, and the maintenance fence blocked every
                    // other writer since: the table is this operation's effect.
                    // The same postcondition as a normal completion decides.
                    let rules = op.schema.as_deref().unwrap_or_default();
                    on_heap(|| {
                        ddl_postconditions::restore_map_members(
                            executor,
                            &op.repo,
                            &op.create_table,
                            rules,
                        )
                    })
                    .await?;
                    return match on_heap(|| {
                        ddl_postconditions::verify_postcondition(executor, db, operation, true, &[])
                    })
                        .await
                    {
                        Ok(evidence) => Ok(ReconcileOutcome::AlreadyApplied(evidence)),
                        Err(error) => Err(doubt(format!(
                            "create table '{}/{}': the table now exists but its postcondition does not hold: {error}",
                            op.repo, op.create_table
                        ))
                        .await),
                    };
                }
                Ok(ReconcileOutcome::ExecuteOnce(true))
            }
            Some("pre_state=present") => {
                if table_exists(&executor.shamir, db, &op.repo, &op.create_table) {
                    return Err(doubt(format!(
                        "create table '{}/{}': the pre-state recorded a conflicting \
                         pre-existing table and it is still present",
                        op.repo, op.create_table
                    ))
                    .await);
                }
                Ok(ReconcileOutcome::ExecuteOnce(true))
            }
            _ => Err(doubt(
                "create intent carries no recorded pre-state (legacy journal); \
                 refusing to guess"
                    .to_string(),
            )
            .await),
        },
        SchemaMigrationOp::CreateIndex(op) => match intent_evidence {
            Some("pre_state=absent") => {
                if on_heap(|| index_exists(executor, &op.repo, &op.table, &op.create_index)).await?
                {
                    // Absent at intent, writers fenced since: the index is this
                    // operation's effect. The same postcondition as a normal
                    // completion decides.
                    return match on_heap(|| {
                        ddl_postconditions::verify_postcondition(executor, db, operation, true, &[])
                    })
                        .await
                    {
                        Ok(evidence) => Ok(ReconcileOutcome::AlreadyApplied(evidence)),
                        Err(error) => Err(doubt(format!(
                            "create index '{}' on '{}/{}': the index now exists but its postcondition does not hold: {error}",
                            op.create_index, op.repo, op.table
                        ))
                        .await),
                    };
                }
                Ok(ReconcileOutcome::ExecuteOnce(true))
            }
            Some("pre_state=present") => {
                if on_heap(|| index_exists(executor, &op.repo, &op.table, &op.create_index)).await?
                {
                    return Err(doubt(format!(
                        "create index '{}' on '{}/{}': the pre-state recorded a \
                         conflicting pre-existing index and it is still present",
                        op.create_index, op.repo, op.table
                    ))
                    .await);
                }
                Ok(ReconcileOutcome::ExecuteOnce(true))
            }
            _ => Err(doubt(
                "create intent carries no recorded pre-state (legacy journal); \
                 refusing to guess"
                    .to_string(),
            )
            .await),
        },
        SchemaMigrationOp::DropTable(op) => {
            if !table_exists(&executor.shamir, db, &op.repo, &op.drop_table) {
                Ok(ReconcileOutcome::AlreadyApplied(format!(
                    "dropped table '{}/{}'",
                    op.repo, op.drop_table
                )))
            } else {
                Ok(ReconcileOutcome::ExecuteOnce(false))
            }
        }
        SchemaMigrationOp::DropIndex(op) => {
            if !on_heap(|| index_exists(executor, &op.repo, &op.table, &op.drop_index)).await? {
                Ok(ReconcileOutcome::AlreadyApplied(format!(
                    "dropped index '{}' on '{}/{}'",
                    op.drop_index, op.repo, op.table
                )))
            } else {
                Ok(ReconcileOutcome::ExecuteOnce(false))
            }
        }
        SchemaMigrationOp::RenameTable(op) => {
            let source = table_exists(&executor.shamir, db, &op.repo, &op.rename_table);
            let destination = table_exists(&executor.shamir, db, &op.repo, &op.to);
            match (source, destination) {
                (false, true) => Ok(ReconcileOutcome::AlreadyApplied(format!(
                    "renamed table '{}/{}' → '{}'",
                    op.repo, op.rename_table, op.to
                ))),
                (true, false) => Ok(ReconcileOutcome::ExecuteOnce(false)),
                _ => Err(doubt(format!(
                    "rename table '{}/{}' → '{}': source and destination are in an \
                     ambiguous state after restart",
                    op.repo, op.rename_table, op.to
                ))
                .await),
            }
        }
        SchemaMigrationOp::RenameIndex(op) => {
            let source = op.rename_index != op.to
                && on_heap(|| index_exists(executor, &op.repo, &op.table, &op.rename_index))
                    .await?;
            let destination =
                on_heap(|| index_exists(executor, &op.repo, &op.table, &op.to)).await?;
            match (source, destination) {
                (false, true) => Ok(ReconcileOutcome::AlreadyApplied(format!(
                    "renamed index '{}' → '{}' on '{}/{}'",
                    op.rename_index, op.to, op.repo, op.table
                ))),
                (true, false) => Ok(ReconcileOutcome::ExecuteOnce(false)),
                _ => Err(doubt(format!(
                    "rename index '{}' → '{}' on '{}/{}': source and destination are in \
                     an ambiguous state after restart",
                    op.rename_index, op.to, op.repo, op.table
                ))
                .await),
            }
        }
        SchemaMigrationOp::SetTableSchema(op) => {
            let table = &op.set_table_schema;
            on_heap(|| {
                ddl_postconditions::restore_map_members(executor, &op.repo, table, &op.schema)
            })
            .await?;
            let rules = stored_rules(executor, &op.repo, table).await?;
            if same_rules(&rules, &op.schema) {
                Ok(ReconcileOutcome::AlreadyApplied(format!(
                    "set schema of table '{}/{}' ({} rules)",
                    op.repo,
                    op.set_table_schema,
                    rules.len()
                )))
            } else {
                // One execution is idempotent under the exact-equality
                // postcondition, so execute-once beats guessing (documented).
                Ok(ReconcileOutcome::ExecuteOnce(false))
            }
        }
        SchemaMigrationOp::AddSchemaRule(op) => {
            let rules = stored_rules(executor, &op.repo, &op.add_schema_rule).await?;
            if rules.iter().any(|rule| same_rule(rule, &op.rule)) {
                Ok(ReconcileOutcome::AlreadyApplied(format!(
                    "added schema rule to table '{}/{}'",
                    op.repo, op.add_schema_rule
                )))
            } else {
                Ok(ReconcileOutcome::ExecuteOnce(false))
            }
        }
        SchemaMigrationOp::RemoveSchemaRule(op) => {
            let rules = stored_rules(executor, &op.repo, &op.remove_schema_rule).await?;
            if !rules.iter().any(|rule| rule.path == op.path) {
                Ok(ReconcileOutcome::AlreadyApplied(format!(
                    "removed schema rule from table '{}/{}'",
                    op.repo, op.remove_schema_rule
                )))
            } else {
                Ok(ReconcileOutcome::ExecuteOnce(false))
            }
        }
        _ => {
            match on_heap(|| reconcile::reconcile(executor, operation, intent_evidence, &[])).await
            {
                Ok(Some(evidence)) => Ok(ReconcileOutcome::AlreadyApplied(evidence)),
                Ok(None) => Ok(ReconcileOutcome::ExecuteOnce(true)),
                Err(error) => {
                    let in_doubt = doubt(error.to_string()).await;
                    Err(if access_denied(&error) {
                        error
                    } else {
                        in_doubt
                    })
                }
            }
        }
    }
}
