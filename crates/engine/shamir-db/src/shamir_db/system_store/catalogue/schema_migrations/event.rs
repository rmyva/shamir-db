use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use shamir_collections::{TFxMap, TMap};
use shamir_types::access::Actor;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::QueryValue;

use super::DatabaseIdentity;
use crate::{DbError, DbResult};
use shamir_query_types::admin::types::schema_migration::{
    MigrationDictionaries, PinnedFieldDictionary, SchemaMigrationBody,
    SchemaMigrationFunctionDependencies, SchemaMigrationMetadata, SchemaMigrationOp,
};
use shamir_query_types::admin::{
    AddSchemaRuleOp, AlterFunctionOp, BindValidatorOp, CheckFunctionOp, CompareDto, ConstraintsDto,
    CreateFunctionOp, CreateIndexOp, CreateTableOp, CreateValidatorOp, DropFunctionOp, DropIndexOp,
    DropTableOp, DropValidatorOp, FieldRuleDto, FkAction, ForeignKeyDto, NumDto,
    RemoveSchemaRuleOp, RenameFunctionOp, RenameIndexOp, RenameTableOp, RenameValidatorOp,
    Retention, SetTableSchemaOp, UnbindValidatorOp,
};
use shamir_query_types::filter::FilterValue;
use shamir_query_types::read::{FieldId, IdPath};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::write::DVal;

pub const JOURNAL_EVENT_VERSION: u16 = 1;
/// Version of a [`JournalEventKind::Refused`] event, which readers of version 1
/// alone cannot read. Every other event keeps version 1.
pub const REFUSED_EVENT_VERSION: u16 = 2;
pub const JOURNAL_RECORD_VERSION: u16 = 1;

#[derive(Clone, Debug)]
pub(super) struct JournalEventInput {
    pub identity: DatabaseIdentity,
    pub sequence: u64,
    pub migration: SchemaMigrationMetadata,
    pub checksum: [u8; 32],
    pub kind: JournalEventKind,
    pub body: Option<SchemaMigrationBody>,
    pub operation_index: Option<u32>,
    pub evidence: Option<String>,
    pub fence_generation: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FormatEpoch {
    Unknown,
    Known(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JournalEventKind {
    Started,
    OperationIntent,
    OperationComplete,
    Applied,
    InDoubt,
    Failed,
    RecoveryAcquired,
    FenceReleased,
    /// An operation was refused and changed nothing: the run ends here and
    /// the event releases its fence. Stored by index, so it stays last.
    Refused,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JournalEvent<B = SchemaMigrationBody> {
    pub version: u16,
    pub event_id: String,
    pub database_identity: DatabaseIdentity,
    pub sequence: u64,
    pub migration: SchemaMigrationMetadata,
    pub checksum: [u8; 32],
    pub kind: JournalEventKind,
    pub body: Option<B>,
    pub timestamp_unix_micros: u64,
    pub actor: String,
    pub server_version: String,
    pub format_epoch: FormatEpoch,
    pub operation_index: Option<u32>,
    pub operation_identity: Option<String>,
    pub evidence: Option<String>,
    pub fence_generation: u64,
    /// Set for a row written before field ids: its body holds stand-in ids,
    /// which these dictionaries spell back to the stored names. Never applied.
    #[serde(skip)]
    pub(crate) named_fields: Option<MigrationDictionaries>,
}

/// Body of a journal row written before the numeric conversion: its operations
/// are stored as named `{operation, payload}` maps, and their field paths and
/// schema bounds are plain names and numbers. Local stored history only;
/// nothing on the network decodes it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NamedJournalBody {
    metadata: SchemaMigrationMetadata,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    function_dependencies: Vec<SchemaMigrationFunctionDependencies>,
    operations: Vec<NamedJournalOp>,
}

/// Stored named spelling of [`SchemaMigrationOp`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "operation", content = "payload", rename_all = "snake_case")]
enum NamedJournalOp {
    CreateTable(Box<NamedCreateTable>),
    DropTable(Box<DropTableOp>),
    RenameTable(Box<RenameTableOp>),
    CreateIndex(Box<NamedCreateIndex>),
    DropIndex(Box<DropIndexOp>),
    RenameIndex(Box<RenameIndexOp>),
    SetTableSchema(Box<NamedSetSchema>),
    AddSchemaRule(Box<NamedAddRule>),
    RemoveSchemaRule(Box<NamedRemoveRule>),
    CreateFunction(Box<CreateFunctionOp>),
    DropFunction(Box<DropFunctionOp>),
    RenameFunction(Box<RenameFunctionOp>),
    CheckFunction(Box<CheckFunctionOp>),
    AlterFunction(Box<AlterFunctionOp>),
    CreateValidator(Box<CreateValidatorOp>),
    DropValidator(Box<DropValidatorOp>),
    RenameValidator(Box<RenameValidatorOp>),
    BindValidator(Box<BindValidatorOp>),
    UnbindValidator(Box<UnbindValidatorOp>),
}

fn main_repo() -> String {
    "main".to_owned()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct NamedCreateTable {
    create_table: String,
    #[serde(default = "main_repo")]
    repo: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    if_not_exists: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    retention: Option<Retention>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    schema: Option<Vec<NamedRule>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct NamedCreateIndex {
    create_index: String,
    table: String,
    fields: Vec<Vec<String>>,
    #[serde(default)]
    unique: bool,
    #[serde(default)]
    sorted: bool,
    #[serde(default = "main_repo")]
    repo: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    index_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fts_tokenizer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fts_language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    functional_op: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    functional_args: Option<Vec<QueryValue>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    vector_dim: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    vector_metric: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    vector_quantization: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    include: Vec<Vec<String>>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    if_not_exists: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct NamedSetSchema {
    set_table_schema: String,
    #[serde(default = "main_repo")]
    repo: String,
    schema: Vec<NamedRule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expected_version: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct NamedAddRule {
    add_schema_rule: String,
    #[serde(default = "main_repo")]
    repo: String,
    rule: NamedRule,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct NamedRemoveRule {
    remove_schema_rule: String,
    #[serde(default = "main_repo")]
    repo: String,
    path: Vec<String>,
}

/// Stored named spelling of [`FieldRuleDto`]: constraints are flat members.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct NamedRule {
    path: Vec<String>,
    r#type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    required: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    nullable: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    unsigned: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    min: Option<NamedNum>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    max: Option<NamedNum>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    len: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    max_len: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    min_len: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    one_of: Option<Vec<QueryValue>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    default: Option<QueryValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    array_of: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scalar: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    format: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    compare: Option<NamedCompare>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    foreign_key: Option<NamedForeignKey>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    unique: Option<bool>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    auto_now: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    auto_now_add: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    keyset_safe: bool,
}

/// A schema bound as stored before [`NumDto`] became numeric only.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
enum NamedNum {
    Int(i64),
    F64(f64),
}

impl From<NamedNum> for NumDto {
    fn from(value: NamedNum) -> Self {
        match value {
            NamedNum::Int(value) => Self::Int(value),
            NamedNum::F64(value) => Self::F64(value),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct NamedCompare {
    other: Vec<String>,
    op: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct NamedForeignKey {
    ref_table: String,
    ref_field: String,
    #[serde(default, skip_serializing_if = "FkAction::is_no_action")]
    on_delete: FkAction,
    #[serde(default, skip_serializing_if = "FkAction::is_no_action")]
    on_update: FkAction,
}

/// Stand-in field ids for the names of one stored body, per repository.
#[derive(Default)]
struct NameIds(TFxMap<String, TMap<String, FieldId>>);

impl NameIds {
    fn id(&mut self, repo: &str, name: String) -> Result<FieldId, String> {
        let names = self.0.entry(repo.to_owned()).or_default();
        let next = FieldId::new(names.len() as u64 + 1).ok_or("field id overflow")?;
        Ok(*names.entry(name).or_insert(next))
    }

    fn path(&mut self, repo: &str, names: Vec<String>) -> Result<IdPath, String> {
        let ids = names
            .into_iter()
            .map(|name| self.id(repo, name))
            .collect::<Result<Vec<_>, _>>()?;
        IdPath::new(ids).ok_or_else(|| "empty field path".to_owned())
    }

    fn paths(&mut self, repo: &str, paths: Vec<Vec<String>>) -> Result<Vec<IdPath>, String> {
        paths
            .into_iter()
            .map(|path| self.path(repo, path))
            .collect()
    }

    /// A stored literal; its map keys are field names.
    fn literal(&mut self, repo: &str, value: QueryValue) -> Result<DVal, String> {
        Ok(match value {
            QueryValue::Null => DVal::Null,
            QueryValue::Bool(value) => DVal::Bool(value),
            QueryValue::Int(value) => DVal::Int(value),
            QueryValue::F64(value) => DVal::Float(value),
            QueryValue::Str(value) => DVal::String(value),
            QueryValue::Bin(value) => DVal::Binary(value),
            QueryValue::List(items) => DVal::Array(self.literals(repo, items)?),
            QueryValue::Map(members) => {
                let mut out = TMap::default();
                for (name, value) in members {
                    let id = self.id(repo, name)?;
                    out.insert(id, self.literal(repo, value)?);
                }
                DVal::Map(out)
            }
            _ => return Err("stored value has no literal form".to_owned()),
        })
    }

    fn literals(&mut self, repo: &str, values: Vec<QueryValue>) -> Result<Vec<DVal>, String> {
        values
            .into_iter()
            .map(|value| self.literal(repo, value))
            .collect()
    }

    fn rule(&mut self, repo: &str, rule: NamedRule) -> Result<FieldRuleDto, String> {
        let compare = match rule.compare {
            Some(compare) => Some(CompareDto {
                other: self.path(repo, compare.other)?,
                op: compare.op,
            }),
            None => None,
        };
        let foreign_key = match rule.foreign_key {
            Some(key) => Some(ForeignKeyDto {
                ref_table: key.ref_table,
                ref_field: self.path(repo, vec![key.ref_field])?,
                on_delete: key.on_delete,
                on_update: key.on_update,
            }),
            None => None,
        };
        Ok(FieldRuleDto {
            path: self.path(repo, rule.path)?,
            r#type: rule.r#type,
            keyset_safe: rule.keyset_safe,
            constraints: ConstraintsDto {
                required: rule.required,
                nullable: rule.nullable,
                unsigned: rule.unsigned,
                min: rule.min.map(NumDto::from),
                max: rule.max.map(NumDto::from),
                len: rule.len,
                max_len: rule.max_len,
                min_len: rule.min_len,
                one_of: rule
                    .one_of
                    .map(|values| self.literals(repo, values))
                    .transpose()?,
                default: rule.default.map(literal_default).transpose()?,
                array_of: rule.array_of,
                scalar: rule.scalar,
                format: rule.format,
                compare,
                foreign_key,
                unique: rule.unique,
                auto_now: rule.auto_now,
                auto_now_add: rule.auto_now_add,
            },
        })
    }

    fn rules(&mut self, repo: &str, rules: Vec<NamedRule>) -> Result<Vec<FieldRuleDto>, String> {
        rules
            .into_iter()
            .map(|rule| self.rule(repo, rule))
            .collect()
    }

    fn operation(&mut self, operation: NamedJournalOp) -> Result<SchemaMigrationOp, String> {
        Ok(match operation {
            NamedJournalOp::CreateTable(op) => {
                let op = *op;
                let schema = match op.schema {
                    Some(rules) => Some(self.rules(&op.repo, rules)?),
                    None => None,
                };
                SchemaMigrationOp::CreateTable(Box::new(CreateTableOp {
                    create_table: op.create_table,
                    repo: op.repo,
                    if_not_exists: op.if_not_exists,
                    retention: op.retention,
                    schema,
                }))
            }
            NamedJournalOp::CreateIndex(op) => {
                let op = *op;
                let fields = self.paths(&op.repo, op.fields)?;
                let include = self.paths(&op.repo, op.include)?;
                let functional_args = match op.functional_args {
                    Some(values) => Some(self.literals(&op.repo, values)?),
                    None => None,
                };
                SchemaMigrationOp::CreateIndex(Box::new(CreateIndexOp {
                    create_index: op.create_index,
                    table: op.table,
                    fields,
                    unique: op.unique,
                    sorted: op.sorted,
                    repo: op.repo,
                    index_type: op.index_type,
                    fts_tokenizer: op.fts_tokenizer,
                    fts_language: op.fts_language,
                    functional_op: op.functional_op,
                    functional_args,
                    vector_dim: op.vector_dim,
                    vector_metric: op.vector_metric,
                    vector_quantization: op.vector_quantization,
                    include,
                    if_not_exists: op.if_not_exists,
                }))
            }
            NamedJournalOp::SetTableSchema(op) => {
                let op = *op;
                let schema = self.rules(&op.repo, op.schema)?;
                SchemaMigrationOp::SetTableSchema(Box::new(SetTableSchemaOp {
                    set_table_schema: op.set_table_schema,
                    repo: op.repo,
                    schema,
                    expected_version: op.expected_version,
                }))
            }
            NamedJournalOp::AddSchemaRule(op) => {
                let op = *op;
                let rule = self.rule(&op.repo, op.rule)?;
                SchemaMigrationOp::AddSchemaRule(Box::new(AddSchemaRuleOp {
                    add_schema_rule: op.add_schema_rule,
                    repo: op.repo,
                    rule,
                }))
            }
            NamedJournalOp::RemoveSchemaRule(op) => {
                let op = *op;
                let path = self.path(&op.repo, op.path)?;
                SchemaMigrationOp::RemoveSchemaRule(Box::new(RemoveSchemaRuleOp {
                    remove_schema_rule: op.remove_schema_rule,
                    repo: op.repo,
                    path,
                }))
            }
            NamedJournalOp::DropTable(op) => SchemaMigrationOp::DropTable(op),
            NamedJournalOp::RenameTable(op) => SchemaMigrationOp::RenameTable(op),
            NamedJournalOp::DropIndex(op) => SchemaMigrationOp::DropIndex(op),
            NamedJournalOp::RenameIndex(op) => SchemaMigrationOp::RenameIndex(op),
            NamedJournalOp::CreateFunction(op) => SchemaMigrationOp::CreateFunction(op),
            NamedJournalOp::DropFunction(op) => SchemaMigrationOp::DropFunction(op),
            NamedJournalOp::RenameFunction(op) => SchemaMigrationOp::RenameFunction(op),
            NamedJournalOp::CheckFunction(op) => SchemaMigrationOp::CheckFunction(op),
            NamedJournalOp::AlterFunction(op) => SchemaMigrationOp::AlterFunction(op),
            NamedJournalOp::CreateValidator(op) => SchemaMigrationOp::CreateValidator(op),
            NamedJournalOp::DropValidator(op) => SchemaMigrationOp::DropValidator(op),
            NamedJournalOp::RenameValidator(op) => SchemaMigrationOp::RenameValidator(op),
            NamedJournalOp::BindValidator(op) => SchemaMigrationOp::BindValidator(op),
            NamedJournalOp::UnbindValidator(op) => SchemaMigrationOp::UnbindValidator(op),
        })
    }

    fn dictionaries(&self) -> Result<MigrationDictionaries, String> {
        let mut all = MigrationDictionaries::new();
        for (repo, names) in &self.0 {
            let pairs = names.iter().map(|(name, id)| (*id, name.as_str()));
            let pinned =
                PinnedFieldDictionary::from_pairs(pairs).map_err(|error| error.to_string())?;
            all.pin(repo.clone(), pinned);
        }
        Ok(all)
    }
}

/// A stored literal default.
fn literal_default(value: QueryValue) -> Result<FilterValue, String> {
    Ok(match value {
        QueryValue::Null => FilterValue::Null,
        QueryValue::Bool(value) => FilterValue::Bool(value),
        QueryValue::Int(value) => FilterValue::Int(value),
        QueryValue::F64(value) => FilterValue::Float(value),
        QueryValue::Str(value) => FilterValue::String(value),
        QueryValue::Bin(value) => FilterValue::Binary(value),
        QueryValue::List(items) => FilterValue::Array(
            items
                .into_iter()
                .map(literal_default)
                .collect::<Result<_, _>>()?,
        ),
        _ => return Err("stored schema default is not a literal".to_owned()),
    })
}

impl JournalEvent<NamedJournalBody> {
    fn lower(self) -> Result<JournalEvent, String> {
        let mut names = NameIds::default();
        let body = match self.body {
            Some(body) => Some(SchemaMigrationBody {
                metadata: body.metadata,
                function_dependencies: body.function_dependencies,
                operations: body
                    .operations
                    .into_iter()
                    .map(|operation| names.operation(operation))
                    .collect::<Result<_, _>>()?,
            }),
            None => None,
        };
        Ok(JournalEvent {
            version: self.version,
            event_id: self.event_id,
            database_identity: self.database_identity,
            sequence: self.sequence,
            migration: self.migration,
            checksum: self.checksum,
            kind: self.kind,
            body,
            timestamp_unix_micros: self.timestamp_unix_micros,
            actor: self.actor,
            server_version: self.server_version,
            format_epoch: self.format_epoch,
            operation_index: self.operation_index,
            operation_identity: self.operation_identity,
            evidence: self.evidence,
            fence_generation: self.fence_generation,
            named_fields: Some(names.dictionaries()?),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SchemaMigrationContext {
    actor: Actor,
    format_epoch: FormatEpoch,
}

impl SchemaMigrationContext {
    pub fn new(actor: Actor, format_epoch: FormatEpoch) -> Self {
        Self {
            actor,
            format_epoch,
        }
    }

    pub fn actor(&self) -> &Actor {
        &self.actor
    }
    pub fn epoch(&self) -> &FormatEpoch {
        &self.format_epoch
    }
}

impl Default for SchemaMigrationContext {
    fn default() -> Self {
        Self::new(Actor::System, FormatEpoch::Unknown)
    }
}

fn event_version(kind: JournalEventKind) -> u16 {
    match kind {
        JournalEventKind::Refused => REFUSED_EVENT_VERSION,
        _ => JOURNAL_EVENT_VERSION,
    }
}

impl JournalEvent {
    pub(super) fn new(input: JournalEventInput, context: &SchemaMigrationContext) -> Self {
        let operation_identity = input
            .operation_index
            .map(|index| format!("{}:{}:{index}", input.migration.id, input.migration.ordinal));
        let timestamp_unix_micros = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_micros()
            .try_into()
            .unwrap_or(u64::MAX);
        Self {
            version: event_version(input.kind),
            event_id: RecordId::new().to_string(),
            database_identity: input.identity,
            sequence: input.sequence,
            migration: input.migration,
            checksum: input.checksum,
            kind: input.kind,
            body: input.body,
            timestamp_unix_micros,
            actor: context.actor.to_string(),
            server_version: env!("CARGO_PKG_VERSION").to_string(),
            format_epoch: context.format_epoch.clone(),
            operation_index: input.operation_index,
            operation_identity,
            evidence: input.evidence,
            fence_generation: input.fence_generation,
            named_fields: None,
        }
    }

    pub(super) fn validate_envelope(&self, row_id: &str) -> DbResult<()> {
        if self.version != event_version(self.kind) {
            return Err(DbError::Internal(format!(
                "schema migration journal row {row_id}: unknown mandatory event version {}",
                self.version
            )));
        }
        self.migration.validate().map_err(|error| {
            DbError::Internal(format!(
                "schema migration journal row {row_id}: invalid migration metadata: {error}"
            ))
        })?;
        if self.sequence == 0
            || self.fence_generation == 0
            || self.event_id.parse::<RecordId>().is_err()
            || self.migration.id.trim().is_empty()
            || self.migration.ordinal == 0
        {
            return Err(DbError::Internal(format!(
                "schema migration journal row {row_id}: invalid sequence, fence, or migration metadata"
            )));
        }
        let body_required = matches!(
            self.kind,
            JournalEventKind::Started | JournalEventKind::RecoveryAcquired
        );
        let operation_required = matches!(
            self.kind,
            JournalEventKind::OperationIntent
                | JournalEventKind::OperationComplete
                | JournalEventKind::Refused
        );
        let evidence_required = matches!(
            self.kind,
            JournalEventKind::OperationComplete
                | JournalEventKind::Applied
                | JournalEventKind::InDoubt
                | JournalEventKind::Failed
                | JournalEventKind::Refused
        );
        let evidence_present = self
            .evidence
            .as_deref()
            .is_some_and(|value| !value.is_empty());
        // An operation intent may record its pre-state as evidence (resume
        // reconcile, R1c step 2b-3b); absence stays valid for every earlier
        // journal.
        let evidence_optional = matches!(self.kind, JournalEventKind::OperationIntent);
        // An in-doubt marker may name the operation it blocks (resume
        // reconcile, R1c step 2b-3b); the open-time marker carries none.
        let operation_allowed = operation_required || self.kind == JournalEventKind::InDoubt;
        if body_required != self.body.is_some()
            || (operation_required && self.operation_index.is_none())
            || (!evidence_optional && evidence_required != evidence_present)
        {
            return Err(DbError::Internal(format!(
                "schema migration journal row {row_id}: body, operation, or evidence fields are invalid for event kind {:?}",
                self.kind
            )));
        }
        if !operation_allowed
            && (self.operation_index.is_some() || self.operation_identity.is_some())
        {
            return Err(DbError::Internal(format!(
                "schema migration journal row {row_id}: non-operation event contains operation fields"
            )));
        }
        if self.operation_identity.as_deref()
            != self
                .operation_index
                .map(|index| format!("{}:{}:{index}", self.migration.id, self.migration.ordinal))
                .as_deref()
        {
            return Err(DbError::Internal(format!(
                "schema migration journal row {row_id}: operation identity mismatch"
            )));
        }
        if let Some(index) = self.operation_index {
            if self
                .body
                .as_ref()
                .is_some_and(|body| index as usize >= body.operations.len())
            {
                return Err(DbError::Internal(format!(
                    "schema migration journal row {row_id}: operation index exceeds body length"
                )));
            }
        }
        if let Some(body) = &self.body {
            // The canonical checksum is verified at the isolated migration
            // boundary over the operations' pinned dictionaries (field-id
            // wire §11); the envelope here proves only body/metadata identity.
            if body.metadata != self.migration {
                return Err(DbError::Internal(format!(
                    "schema migration journal row {row_id}: body metadata mismatch"
                )));
            }
        }
        if self.actor.trim().is_empty() || self.server_version.trim().is_empty() {
            return Err(DbError::Internal(format!(
                "schema migration journal row {row_id}: actor or server version is empty"
            )));
        }
        Ok(())
    }
}

pub(super) fn event_row(event: &JournalEvent) -> DbResult<crate::types::value::QueryValue> {
    let bytes = wire_encode(event)
        .map_err(|error| DbError::Internal(format!("encode schema migration event: {error}")))?;
    let mut row = crate::types::common::new_map();
    row.insert(
        "record_version".into(),
        crate::types::value::QueryValue::Str(JOURNAL_RECORD_VERSION.to_string()),
    );
    row.insert(
        "record_type".into(),
        crate::types::value::QueryValue::Str("event".into()),
    );
    row.insert(
        "record_key".into(),
        crate::types::value::QueryValue::Str(format!(
            "event/{}/{}",
            event.database_identity, event.sequence
        )),
    );
    row.insert(
        "database_identity".into(),
        crate::types::value::QueryValue::Str(event.database_identity.to_string()),
    );
    row.insert(
        "sequence".into(),
        crate::types::value::QueryValue::Str(event.sequence.to_string()),
    );
    row.insert(
        "event_id".into(),
        crate::types::value::QueryValue::Str(event.event_id.clone()),
    );
    row.insert("event".into(), crate::types::value::QueryValue::Bin(bytes));
    Ok(crate::types::value::QueryValue::Map(row))
}

pub(super) fn decode_event_row(
    row_id: &str,
    value: &crate::types::value::QueryValue,
) -> DbResult<JournalEvent> {
    let Some(crate::types::value::QueryValue::Bin(bytes)) = value.get("event") else {
        return Err(DbError::Internal(format!(
            "schema migration journal row {row_id}: missing or non-binary event payload"
        )));
    };
    decode_event(bytes, row_id)
}

fn decode_event(bytes: &[u8], row_id: &str) -> DbResult<JournalEvent> {
    // Numeric journal bytes (wire_decode refuses trailing bytes internally).
    match wire_decode::<JournalEvent>(bytes) {
        Ok(event) => {
            event.validate_envelope(row_id)?;
            return Ok(event);
        }
        // A valid numeric envelope followed by trailing bytes is definite
        // corruption: keep the historical diagnostic instead of falling
        // through to the legacy named decoder, which cannot read numeric
        // bytes at all.
        Err(shamir_query_types::wire::codec::StrictIdsError::Decode(
            rmp_serde::decode::Error::Syntax(message),
        )) if message == "trailing bytes after MessagePack value" => {
            return Err(DbError::Internal(format!(
                "schema migration journal row {row_id}: trailing bytes after event payload"
            )));
        }
        // Otherwise fall through to the legacy named decode path.
        Err(_) => {}
    }
    // Legacy named bytes (pre-conversion journal rows).
    let mut decoder = rmp_serde::Deserializer::new(std::io::Cursor::new(bytes));
    let event = JournalEvent::<NamedJournalBody>::deserialize(&mut decoder).map_err(|error| {
        DbError::Internal(format!(
            "schema migration journal row {row_id}: event decode failed: {error}"
        ))
    })?;
    if decoder.position() != bytes.len() as u64 {
        return Err(DbError::Internal(format!(
            "schema migration journal row {row_id}: trailing bytes after event payload"
        )));
    }
    let event = event.lower().map_err(|error| {
        DbError::Internal(format!(
            "schema migration journal row {row_id}: event decode failed: {error}"
        ))
    })?;
    event.validate_envelope(row_id)?;
    Ok(event)
}
