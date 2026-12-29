//! Application-schema migrations from a document: status, plan and apply.

use std::cell::RefCell;

use serde::Deserialize;
use serde_json::{json, Value};
use shamir_client::{
    ApplicationMigrationSet, ClientError, LostOutcome, MigrationError, MigrationStatus,
    PrefixCoverage,
};
use shamir_collections::TMap;
use shamir_query_builder::ddl;
use shamir_query_builder::dict::{DictError, FieldResolver, LocalFieldDictionary};
use shamir_query_builder::SchemaMigration;
use shamir_query_types::admin::types::schema_migration::{
    MigrationDictionaries, PinnedFieldDictionary, SchemaMigrationBody,
    SchemaMigrationFunctionDependencies, SchemaMigrationPlanResult, SchemaMigrationTarget,
};
use shamir_query_types::admin::Retention;
use shamir_query_types::batch::BatchOp;
use shamir_query_types::read::FieldId;
use shamir_query_types::WriteOp;
use shamir_types::types::record_id::RecordId;

use super::code::{source_lang, wasm_lang};
use super::named::{AnyName, DdlWork, IndexSpec};
use super::plan::{Guard, Plan, Refusal, Work};
use super::schema::{RuleDoc, SchemaDoc, TableDoc};
use crate::shell::commands::data::document::{parse, read_file, FieldPath};
use crate::shell::commands::maintenance::database_id;
use crate::shell::connect::{request_error, SessionClient};
use crate::shell::output::{self, ShellError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::shell) enum MigrationStep {
    Status,
    Plan,
    Apply,
}

/// One planned `schema-migration` command over a migration document.
pub(in crate::shell) struct SchemaMigrationWork {
    step: MigrationStep,
    database_identity: RecordId,
    /// `None` until read from standard input.
    file: Option<MigrationFile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MigrationFile {
    migrations: Vec<MigrationDoc>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MigrationDoc {
    id: String,
    ordinal: u64,
    name: String,
    #[serde(default)]
    dependencies: Vec<SchemaMigrationFunctionDependencies>,
    operations: Vec<OperationDoc>,
}

fn main_repo() -> String {
    "main".to_owned()
}

/// The detail of a planned-command refusal, for the migration document.
fn detail(refusal: Refusal) -> String {
    refusal.detail.unwrap_or_default()
}

/// The operations a migration admits.
#[derive(Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum OperationDoc {
    CreateTable {
        #[serde(default = "main_repo")]
        repo: String,
        table: String,
        #[serde(default)]
        if_not_exists: bool,
        #[serde(default)]
        schema: Vec<RuleDoc>,
        #[serde(default)]
        retention: Option<Retention>,
    },
    DropTable {
        #[serde(default = "main_repo")]
        repo: String,
        table: String,
        #[serde(default)]
        if_exists: bool,
        #[serde(default)]
        cascade: bool,
    },
    RenameTable {
        #[serde(default = "main_repo")]
        repo: String,
        from: String,
        to: String,
    },
    CreateIndex(Box<IndexSpec>),
    DropIndex {
        #[serde(default = "main_repo")]
        repo: String,
        table: String,
        name: String,
        #[serde(default)]
        if_exists: bool,
    },
    RenameIndex {
        #[serde(default = "main_repo")]
        repo: String,
        table: String,
        from: String,
        to: String,
    },
    SetSchema {
        #[serde(default = "main_repo")]
        repo: String,
        table: String,
        rules: Vec<RuleDoc>,
    },
    AddRule {
        #[serde(default = "main_repo")]
        repo: String,
        table: String,
        rule: Box<RuleDoc>,
    },
    RemoveRule {
        #[serde(default = "main_repo")]
        repo: String,
        table: String,
        path: FieldPath,
    },
    CreateFunction {
        name: String,
        #[serde(default)]
        source: Option<String>,
        #[serde(default)]
        wasm_base64: Option<String>,
        #[serde(default)]
        lang: Option<String>,
        #[serde(default)]
        replace: bool,
        #[serde(default)]
        visibility: Option<String>,
        #[serde(default)]
        security: Option<String>,
        #[serde(default)]
        optimize: Option<String>,
    },
    DropFunction {
        name: String,
        #[serde(default)]
        if_exists: bool,
    },
    RenameFunction {
        from: String,
        to: String,
    },
    CheckFunction {
        #[serde(default)]
        source: Option<String>,
        #[serde(default)]
        wasm_base64: Option<String>,
        #[serde(default)]
        lang: Option<String>,
    },
    AlterFunction {
        name: String,
        optimize: String,
    },
    CreateValidator {
        name: String,
        #[serde(default)]
        source: Option<String>,
        #[serde(default)]
        wasm_base64: Option<String>,
        #[serde(default)]
        lang: Option<String>,
        #[serde(default)]
        replace: bool,
    },
    DropValidator {
        name: String,
        #[serde(default)]
        if_exists: bool,
    },
    RenameValidator {
        from: String,
        to: String,
    },
    BindValidator {
        name: String,
        #[serde(default = "main_repo")]
        repo: String,
        table: String,
        on: Vec<WriteOp>,
        #[serde(default)]
        priority: Option<u16>,
    },
    UnbindValidator {
        name: String,
        #[serde(default = "main_repo")]
        repo: String,
        table: String,
    },
}

/// Records the field names a definition spells.
#[derive(Default)]
struct Recorder(RefCell<Vec<String>>);

impl FieldResolver for Recorder {
    fn field(&self, name: &str) -> Result<FieldId, DictError> {
        let mut names = self.0.borrow_mut();
        let known = names.iter().position(|known| known == name);
        let index = match known {
            Some(index) => index,
            None => {
                names.push(name.to_owned());
                names.len() - 1
            }
        };
        let id = index as u64 + 1;
        FieldId::new(id).ok_or(DictError::InvalidFieldId(id))
    }
}

impl OperationDoc {
    /// The definition that spells field names, for the operations that do.
    fn named(&self) -> Option<DdlWork> {
        Some(match self {
            Self::CreateTable {
                repo,
                table,
                if_not_exists,
                schema,
                retention,
            } => DdlWork::CreateTable {
                repo: repo.clone(),
                table: table.clone(),
                if_not_exists: *if_not_exists,
                doc: TableDoc {
                    schema: schema.clone(),
                    retention: retention.clone(),
                },
            },
            Self::CreateIndex(index) => DdlWork::CreateIndex(index.clone()),
            Self::SetSchema { repo, table, rules } => DdlWork::SetSchema {
                repo: repo.clone(),
                table: table.clone(),
                doc: SchemaDoc {
                    rules: rules.clone(),
                    expected_version: None,
                },
            },
            Self::AddRule { repo, table, rule } => DdlWork::AddRule {
                repo: repo.clone(),
                table: table.clone(),
                rule: rule.clone(),
            },
            Self::RemoveRule { repo, table, path } => DdlWork::RemoveRule {
                repo: repo.clone(),
                table: table.clone(),
                path: path.0.clone(),
            },
            _ => return None,
        })
    }

    /// What applying this operation loses, if anything.
    fn loss(&self) -> Option<String> {
        match self {
            Self::DropTable { repo, table, .. } => {
                Some(format!("the table {repo}/{table} and its records"))
            }
            Self::DropIndex {
                repo, table, name, ..
            } => Some(format!("the index {name} of {repo}/{table}")),
            Self::RemoveRule { repo, table, path } => Some(format!(
                "the schema rule of {} in {repo}/{table}",
                path.0.join(".")
            )),
            Self::DropFunction { name, .. } => Some(format!("the function {name}")),
            Self::DropValidator { name, .. } => Some(format!("the validator {name}")),
            Self::CreateFunction {
                name,
                replace: true,
                ..
            }
            | Self::CreateValidator {
                name,
                replace: true,
                ..
            } => Some(format!("the stored module of {name}")),
            _ => None,
        }
    }

    fn lower(
        &self,
        db: &str,
        dictionaries: &TMap<String, LocalFieldDictionary>,
    ) -> Result<BatchOp, String> {
        if let Some(work) = self.named() {
            let built = match dictionaries.get(work.repo()) {
                Some(dictionary) => work.build(dictionary),
                None => work.build(&AnyName),
            };
            return built.map_err(|error| error.to_string());
        }
        let built = match self {
            Self::DropTable {
                repo,
                table,
                if_exists,
                cascade,
            } => {
                let mut drop = ddl::drop_table(table.clone())
                    .repo(repo.clone())
                    .hmac(String::new());
                if *if_exists {
                    drop = drop.if_exists();
                }
                if *cascade {
                    drop = drop.cascade();
                }
                drop.build()
            }
            Self::RenameTable { repo, from, to } => Ok(ddl::rename_table(from.clone(), to.clone())
                .repo(repo.clone())
                .build()),
            Self::DropIndex {
                repo,
                table,
                name,
                if_exists,
            } => {
                let mut drop = ddl::drop_index(name.clone(), table.clone())
                    .repo(repo.clone())
                    .hmac(String::new());
                if *if_exists {
                    drop = drop.if_exists();
                }
                drop.build()
            }
            Self::RenameIndex {
                repo,
                table,
                from,
                to,
            } => Ok(ddl::rename_index(table.clone(), from.clone(), to.clone())
                .repo(repo.clone())
                .build()),
            Self::CreateFunction {
                name,
                source,
                wasm_base64,
                lang,
                replace,
                visibility,
                security,
                optimize,
            } => {
                let mut create = ddl::create_function(name.clone()).hmac(String::new());
                match (source, wasm_base64) {
                    (Some(source), wasm) => {
                        let lang =
                            source_lang(lang.as_deref(), "create_function").map_err(detail)?;
                        create = create.source(lang, source.clone());
                        // Both given: passed on, the server refuses the pair.
                        if let Some(wasm) = wasm {
                            create = create.wasm(wasm.clone());
                        }
                    }
                    (None, Some(wasm)) => {
                        wasm_lang(lang.as_deref()).map_err(detail)?;
                        create = create.wasm(wasm.clone());
                    }
                    (None, None) => {
                        return Err("create_function needs source or wasm_base64".to_owned())
                    }
                }
                if *replace {
                    create = create.replace();
                }
                if let Some(visibility) = visibility {
                    create = create.visibility(visibility.clone());
                }
                if let Some(security) = security {
                    create = create.security(security.clone());
                }
                if let Some(optimize) = optimize {
                    create = create.optimize(optimize.clone());
                }
                create.build()
            }
            Self::DropFunction { name, if_exists } => {
                let mut drop = ddl::drop_function(name.clone()).hmac(String::new());
                if *if_exists {
                    drop = drop.if_exists();
                }
                drop.build()
            }
            Self::RenameFunction { from, to } => Ok(ddl::rename_function(from.clone(), to.clone())),
            Self::CheckFunction {
                source,
                wasm_base64,
                lang,
            } => {
                let mut check = ddl::check_function();
                match (source, wasm_base64) {
                    (Some(source), wasm) => {
                        let lang =
                            source_lang(lang.as_deref(), "check_function").map_err(detail)?;
                        check = check.source(lang, source.clone());
                        // Both given: passed on, the server refuses the pair.
                        if let Some(wasm) = wasm {
                            check = check.wasm(wasm.clone());
                        }
                    }
                    (None, Some(wasm)) => {
                        wasm_lang(lang.as_deref()).map_err(detail)?;
                        check = check.wasm(wasm.clone());
                    }
                    (None, None) => {
                        return Err("check_function needs source or wasm_base64".to_owned())
                    }
                }
                check.build()
            }
            Self::AlterFunction { name, optimize } => {
                Ok(ddl::alter_function(name.clone(), optimize.clone()))
            }
            Self::CreateValidator {
                name,
                source,
                wasm_base64,
                lang,
                replace,
            } => {
                let mut create = ddl::create_validator(name.clone()).hmac(String::new());
                match (source, wasm_base64) {
                    (Some(source), wasm) => {
                        let lang =
                            source_lang(lang.as_deref(), "create_validator").map_err(detail)?;
                        create = create.source(lang, source.clone());
                        // Both given: passed on, the server refuses the pair.
                        if let Some(wasm) = wasm {
                            create = create.wasm(wasm.clone());
                        }
                    }
                    (None, Some(wasm)) => {
                        wasm_lang(lang.as_deref()).map_err(detail)?;
                        create = create.wasm(wasm.clone());
                    }
                    (None, None) => {
                        return Err("create_validator needs source or wasm_base64".to_owned())
                    }
                }
                if *replace {
                    create = create.replace();
                }
                create.build()
            }
            Self::DropValidator { name, if_exists } => {
                let mut drop = ddl::drop_validator(name.clone()).hmac(String::new());
                if *if_exists {
                    drop = drop.if_exists();
                }
                drop.build()
            }
            Self::RenameValidator { from, to } => {
                Ok(ddl::rename_validator(from.clone(), to.clone()))
            }
            Self::BindValidator {
                name,
                repo,
                table,
                on,
                priority,
            } => Ok(ddl::bind_validator(name.clone(), table.clone())
                .db(db)
                .repo(repo.clone())
                .ops(on.iter().copied())
                .priority(priority.unwrap_or(1500))
                .build()),
            Self::UnbindValidator { name, repo, table } => {
                Ok(ddl::unbind_validator(name.clone(), table.clone())
                    .db(db)
                    .repo(repo.clone())
                    .build())
            }
            Self::CreateTable { .. }
            | Self::CreateIndex(_)
            | Self::SetSchema { .. }
            | Self::AddRule { .. }
            | Self::RemoveRule { .. } => return Err("unexpected definition".to_owned()),
        };
        built.map_err(|error| error.to_string())
    }
}

impl MigrationFile {
    fn bodies(
        &self,
        db: &str,
        dictionaries: &TMap<String, LocalFieldDictionary>,
    ) -> Result<Vec<SchemaMigrationBody>, String> {
        self.migrations
            .iter()
            .map(|doc| -> Result<SchemaMigrationBody, String> {
                let mut migration =
                    SchemaMigration::new(doc.id.clone(), doc.ordinal, doc.name.clone())
                        .dependencies(doc.dependencies.clone());
                for operation in &doc.operations {
                    migration = migration
                        .op(operation.lower(db, dictionaries)?)
                        .map_err(|error| error.to_string())?;
                }
                migration.build().map_err(|error| error.to_string())
            })
            .collect()
    }

    /// The field names each repository's definitions spell.
    fn names(&self) -> Result<TMap<String, Vec<String>>, ShellError> {
        let mut names: TMap<String, Vec<String>> = shamir_collections::new_map();
        for operation in self.migrations.iter().flat_map(|doc| &doc.operations) {
            let Some(work) = operation.named() else {
                continue;
            };
            let recorder = Recorder::default();
            work.build(&recorder)
                .map_err(|_| ShellError::InvalidDocument)?;
            let known = names.entry(work.repo().to_owned()).or_default();
            for name in recorder.0.into_inner() {
                if !known.contains(&name) {
                    known.push(name);
                }
            }
        }
        Ok(names)
    }
}

fn parse_file(bytes: &[u8]) -> Result<MigrationFile, Refusal> {
    let file: MigrationFile = parse(bytes)?;
    file.bodies("", &shamir_collections::new_map())
        .map_err(Refusal::document)?;
    Ok(file)
}

/// Plan `schema-migration status|plan|apply` over a document.
pub(in crate::shell) fn plan_migration(
    step: MigrationStep,
    identity: &str,
    path: Option<String>,
    yes: bool,
    interactive: bool,
) -> Result<Plan, Refusal> {
    let database_identity = database_id(identity)?;
    let file = match path {
        Some(path) => Some(parse_file(&read_file(&path)?)?),
        None if interactive => return Err(ShellError::DocumentRequired.into()),
        None => None,
    };
    let id = match step {
        MigrationStep::Status => "schema-migration status",
        MigrationStep::Plan => "schema-migration plan",
        MigrationStep::Apply => "schema-migration apply",
    };
    let guard = match (step, &file) {
        (MigrationStep::Apply, Some(file)) => {
            let lost: Vec<String> = file
                .migrations
                .iter()
                .flat_map(|doc| &doc.operations)
                .filter_map(OperationDoc::loss)
                .collect();
            if lost.is_empty() {
                Guard::Change { yes }
            } else {
                Guard::Destroy {
                    yes,
                    loss: lost.join("; "),
                }
            }
        }
        (MigrationStep::Apply, None) => Guard::Destroy {
            yes,
            loss: "what the next migration on standard input drops or replaces".to_owned(),
        },
        _ => Guard::Read,
    };
    Ok(Plan {
        id,
        op: "ApplicationSchema",
        guard,
        needs_db: true,
        work: Work::Migration(Box::new(SchemaMigrationWork {
            step,
            database_identity,
            file,
        })),
    })
}

/// The definitions of `file` as a validated set, their field names lowered
/// through the live dictionaries.
async fn migration_set(
    client: &SessionClient,
    db: &str,
    file: &MigrationFile,
) -> Result<ApplicationMigrationSet, ShellError> {
    let sdk = client.sdk();
    let mut local = shamir_collections::new_map();
    let mut pinned = MigrationDictionaries::new();
    for (repo, names) in file.names()? {
        if names.is_empty() {
            continue;
        }
        sdk.dump_repo(db, &repo).await.map_err(request_error)?;
        let spelled: Vec<&str> = names.iter().map(String::as_str).collect();
        sdk.touch_fields(db, &repo, &spelled)
            .await
            .map_err(request_error)?;
        let (_, map) = sdk.repo_dictionary(db, &repo).ok_or(ShellError::Server)?;
        let mut dictionary = LocalFieldDictionary::new();
        let mut reverse = PinnedFieldDictionary::new();
        for (id, name) in map.entries() {
            let id = FieldId::new(id).ok_or(ShellError::Server)?;
            dictionary
                .touch(&name, id)
                .map_err(|_| ShellError::Server)?;
            reverse.insert(id, &name).map_err(|_| ShellError::Server)?;
        }
        local.insert(repo.clone(), dictionary);
        pinned.pin(repo, reverse);
    }
    let bodies = file
        .bodies(db, &local)
        .map_err(|_| ShellError::InvalidDocument)?;
    ApplicationMigrationSet::with_dictionaries(bodies, &pinned)
        .map_err(|_| ShellError::InvalidDocument)
}

impl SchemaMigrationWork {
    /// `apply` runs the migration; `status` and `plan` only read.
    pub(super) fn is_apply(&self) -> bool {
        self.step == MigrationStep::Apply
    }

    pub(super) fn awaits_document(&self) -> bool {
        self.file.is_none()
    }

    pub(super) fn load_document(&mut self, bytes: &[u8]) -> Result<(), Refusal> {
        self.file = Some(parse_file(bytes)?);
        Ok(())
    }

    /// cancel-safe: NO — a sent apply may still execute.
    pub(super) async fn run(self, client: &SessionClient, db: &str) -> Result<Value, ShellError> {
        let file = self.file.as_ref().ok_or(ShellError::DocumentRequired)?;
        let set = migration_set(client, db, file).await?;
        let target = SchemaMigrationTarget {
            database_identity: self.database_identity,
        };
        let sdk = client.sdk();
        match self.step {
            MigrationStep::Status => {
                let status = sdk.status(db, target, &set).await.map_err(refused)?;
                status_value(status)
            }
            MigrationStep::Plan => match sdk.plan(db, target, &set).await {
                Ok(plan) => plan_value(&plan),
                Err(MigrationError::NothingToApply) => Ok(json!({ "nothing_to_apply": true })),
                Err(error) => Err(refused(error)),
            },
            MigrationStep::Apply => match sdk.apply_next(db, target, &set).await {
                Ok(applied) => Ok(json!({
                    "applied": true,
                    "migration_id": output::sanitize(&applied.migration_id),
                    "ordinal": applied.ordinal.to_string(),
                    "checksum": hex::encode(applied.checksum),
                    "status": output::sanitize(&applied.status),
                    "fence_generation": applied.fence_generation.map(|g| g.to_string()),
                })),
                Err(MigrationError::NothingToApply) => Ok(json!({ "applied": false })),
                Err(error) => Err(refused(error)),
            },
        }
    }
}

fn status_value(status: MigrationStatus) -> Result<Value, ShellError> {
    let coverage = match status.coverage {
        PrefixCoverage::Empty => "empty",
        PrefixCoverage::Verified { .. } => "verified",
        PrefixCoverage::Drift { .. } => "drift",
        PrefixCoverage::JournalBeyondSet { .. } => "journal_beyond_set",
        PrefixCoverage::Gap { .. } => "gap",
        PrefixCoverage::Unverified { .. } => "unverified",
        // A coverage this build does not know proves nothing.
        _ => "unverified",
    };
    Ok(json!({
        "database_identity":
            output::sanitize(&status.reported_target.database_identity.to_string()),
        "last_applied_id": status.last_applied_id.as_deref().map(output::sanitize),
        "last_applied_ordinal": status.last_applied_ordinal.to_string(),
        "coverage": coverage,
        "next_local_ordinal": status.next_local_ordinal.map(|ordinal| ordinal.to_string()),
        "fence_generation": status.fence_generation.to_string(),
        "in_flight": status.in_flight.is_some(),
        "error": output::serialized(&status.server_error)?,
    }))
}

fn plan_value(plan: &SchemaMigrationPlanResult) -> Result<Value, ShellError> {
    let operations: Vec<Value> = plan
        .operations
        .iter()
        .map(|operation| {
            json!({
                "index": operation.operation_index.to_string(),
                "kind": format!("{:?}", operation.operation_kind),
                "target": output::sanitize(&operation.target),
                "work_bound": operation.work_bound.map(|bound| bound.to_string()),
            })
        })
        .collect();
    Ok(json!({
        "migration_id": output::sanitize(&plan.migration.id),
        "ordinal": plan.migration.ordinal.to_string(),
        "checksum": hex::encode(plan.checksum),
        "predecessor_ordinal": plan.predecessor.ordinal.to_string(),
        "operations": operations,
        "warnings": output::serialized(&plan.warnings)?,
        "requires_server_wide_fence": plan.requires_server_wide_fence,
    }))
}

fn refused(error: MigrationError) -> ShellError {
    match error {
        MigrationError::Client(error) => request_error(error),
        MigrationError::Server { code, .. } => request_error(ClientError::Server {
            code,
            outcome: LostOutcome::Unknown,
        }),
        MigrationError::InProgress { .. } => ShellError::SchemaMigrationInProgress,
        MigrationError::InDoubt { .. } => ShellError::SchemaMigrationInDoubt,
        MigrationError::ChecksumMismatch { .. }
        | MigrationError::Drift { .. }
        | MigrationError::JournalUnverified { .. } => ShellError::SchemaMigrationChecksumMismatch,
        MigrationError::Gap { .. } | MigrationError::JournalBeyondSet { .. } => {
            ShellError::SchemaMigrationGap
        }
        MigrationError::PredecessorMismatch { .. } => {
            ShellError::SchemaMigrationPredecessorMismatch
        }
        MigrationError::FollowerReadOnly { .. } => ShellError::SchemaMigrationFollowerReadOnly,
        MigrationError::DurabilityUnavailable { .. } => {
            ShellError::SchemaMigrationDurabilityUnavailable
        }
        MigrationError::PostconditionFailed { .. } => {
            ShellError::SchemaMigrationPostconditionFailed
        }
        MigrationError::IdentityMismatch { .. } => ShellError::SchemaMigrationIdentityMismatch,
        MigrationError::DeferredOperation { .. } => ShellError::SchemaMigrationOperationDeferred,
        MigrationError::InvalidSet(_) | MigrationError::Canonical(_) => ShellError::InvalidDocument,
        // The server answered: the session stays, only the outcome is unknown.
        MigrationError::UnknownOutcome {
            server_code: Some(_),
            ..
        } => ShellError::OutcomeUnknown,
        MigrationError::UnknownOutcome { .. } => ShellError::Timeout,
        MigrationError::UnsupportedServer { .. } => ShellError::Unsupported,
        _ => ShellError::Server,
    }
}

#[cfg(test)]
#[path = "../../tests/commands/maintenance/migrate_source_lang_tests.rs"]
mod migrate_source_lang_tests;
