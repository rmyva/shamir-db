//! Catalogue commands (design §4.3, R5a): `db list`, `repo list`,
//! `repo describe`, `table list`, `index list`, `function list`,
//! `table describe`, `table schema`.
//!
//! Mapping evidence (all OBSERVED on this branch):
//! - `db list`      → `ListOp::Databases`    — handler
//!   `crates/engine/shamir-db/src/shamir_db/execute/admin_meta/admin_list.rs:33-38`
//!   (`List(Root)`; response key `databases`, `List` of `Str`).
//! - `repo list`    → `ListOp::Repos`        — `admin_list.rs:39-55`
//!   (`List(Database)`; key `repos`, `List` of `Str`).
//! - `repo describe` → `DescribeRepo` — `admin_repo_durability.rs:182-278`
//!   (superuser + `Read(repo)`).
//! - `table list`   → `ListOp::Tables`       — `admin_list.rs:57-75`
//!   (`List(Store)`; keys `tables` (`List` of `Str`), `repo` (`Str`)).
//! - `index list`   → `ListOp::Indexes`      — `admin_list.rs:113-177`
//!   (`List(Table)`; keys `indexes` (`List` of objects with `name`/`unique`
//!   and optional `kind`), `table`, `repo`).
//! - `function list` → `ListOp::Functions`   — `admin_list.rs:179-211`
//!   (`List(FunctionNamespace)`; key `functions`, `List` of objects with
//!   `name`/`kind`).
//! - `table describe` → `DescribeTable`      — `admin_describe.rs:37-246`
//!   (`Read(table)`; gate-exempt per `handlers/admin.rs:616-629`; keys
//!   `describe_table`, `repo`, `schema`, `schema_version`, `indexes`,
//!   `validators`, `retention`/`buffer` (object or null), `owner`, `group`,
//!   `mode`; `owner` is the u64 principal id as an `Int` bit pattern, the
//!   `System` owner is the only special text, `group` may be null).
//! - `table schema` → `GetTableSchema`       —
//!   `crates/engine/shamir-db/src/shamir_db/execute/admin_ddl/admin_schema.rs:932-988`
//!   (`Read(table)`; keys `get_table_schema`, `repo`, `schema` (`List` of
//!   objects), `schema_version`).
//!
//! Builders only (no direct `BatchOp` construction); the wire batch goes
//! through `SessionClient::execute(db, batch)`, the request built by
//! `Batch::try_build` (client-side validation). Table-scoped builders
//! get an explicit `.repo(...)` to avoid silently targeting the default `main`.
//!
//! Errors: server failures route through
//! `crate::shell::connect::request_error`, which maps only the typed
//! allowlisted codes (access/permission → Denied, everything else →
//! Server). Local structural problems are never forged into
//! `ClientError`: a builder-validation failure is `Usage`, and a response
//! shape that does not match the observed contract above is `Server` —
//! projected through typed allowlisting so a malicious peer cannot smuggle
//! unexpected fields or shapes into the output. Authorized text is sanitized.

use serde_json::Value;

use super::super::output::{value, ShellError};
use crate::shell::connect::{request_error, SessionClient};
use shamir_client::BatchResponse;
use shamir_collections::TMap;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl::{
    describe_repo, describe_table, get_table_schema, list_databases, list_functions, list_indexes,
    list_repos, list_tables,
};
use shamir_query_types::admin::{BufferConfigDto, FieldRuleDto, Retention};
use shamir_query_types::batch::BatchOp;
use shamir_query_types::read::receipts::{
    DescribeTableReceipt, ListDirectoryReceipt, RepoDurability, RepoReceiptDto,
    RepoReplicationServe, RepoRetentionOverflow, RepoWalCommit, SchemaGetReceipt, SchemaIndexEntry,
    SchemaReceiptDto, TypedReplyDto, ValidatorBindingDto,
};
use shamir_query_types::read::{OpSlot, QueryRecord};
use shamir_query_types::write::DVal;
use shamir_types::types::value::QueryValue;

/// R5a catalogue commands.
#[derive(Debug, Clone)]
pub(in crate::shell) enum Catalogue {
    Databases,
    Repos,
    DescribeRepo { repo: String },
    Tables { repo: String },
    Indexes { repo: String, table: String },
    Functions { folder: Option<String> },
    Describe { repo: String, table: String },
    Schema { repo: String, table: String },
}

impl Catalogue {
    /// Stable space-separated command id (JSON v1 `command` field, design §5).
    pub(in crate::shell) fn id(&self) -> &'static str {
        match self {
            Catalogue::Databases => "db list",
            Catalogue::Repos => "repo list",
            Catalogue::DescribeRepo { .. } => "repo describe",
            Catalogue::Tables { .. } => "table list",
            Catalogue::Indexes { .. } => "index list",
            Catalogue::Functions { .. } => "function list",
            Catalogue::Describe { .. } => "table describe",
            Catalogue::Schema { .. } => "table schema",
        }
    }

    /// Wire operation label (JSON v1 `op` field, design §5).
    pub(in crate::shell) fn op(&self) -> &'static str {
        match self {
            Catalogue::Databases
            | Catalogue::Repos
            | Catalogue::Tables { .. }
            | Catalogue::Indexes { .. }
            | Catalogue::Functions { .. } => "List",
            Catalogue::DescribeRepo { .. } => "DescribeRepo",
            Catalogue::Describe { .. } => "DescribeTable",
            Catalogue::Schema { .. } => "GetTableSchema",
        }
    }

    /// Execute against the routing database `db` (the batch permission
    /// floor, design §4 preamble). Authorization happens exclusively on the
    /// normal remote route; this code sends no privilege material.
    /// cancel-safe: NO — a sent batch may still execute; do not retry on timeout.
    pub(in crate::shell) async fn execute(
        &self,
        client: &SessionClient,
        db: &str,
    ) -> Result<Value, ShellError> {
        let op = match self {
            Catalogue::Databases => list_databases(),
            Catalogue::Repos => list_repos(),
            Catalogue::DescribeRepo { repo } => describe_repo(repo.clone()).repo(db).build(),
            Catalogue::Tables { repo } => list_tables().repo(repo.clone()).build(),
            Catalogue::Indexes { repo, table } => {
                list_indexes(table.clone()).repo(repo.clone()).build()
            }
            Catalogue::Functions { folder } => {
                let b = list_functions();
                match folder {
                    Some(f) => b.folder(f.clone()).build(),
                    None => b.build(),
                }
            }
            Catalogue::Describe { repo, table } => {
                describe_table(table.clone()).repo(repo.clone()).build()
            }
            Catalogue::Schema { repo, table } => {
                get_table_schema(table.clone()).repo(repo.clone()).build()
            }
        };
        self.run(client, db, op).await
    }

    /// Send one single-op batch and project the single direct result.
    async fn run(
        &self,
        client: &SessionClient,
        db: &str,
        op: BatchOp,
    ) -> Result<Value, ShellError> {
        let mut batch = Batch::new();
        let handle = batch.insert(RESULT_ALIAS, op);
        // Client-side validation failure is a local usage problem, not a
        // server outcome — never forged into a `ClientError`.
        let request = batch.try_build().map_err(|_| ShellError::Usage)?;
        // A schema comes back under field ids. Their dictionary is fetched
        // first, so the request declares the one that names them.
        if let Catalogue::Describe { repo, .. } | Catalogue::Schema { repo, .. } = self {
            // A failure shows when the names are needed, after the server's
            // own refusal of the request.
            let _ = client.dump_repo(db, repo).await;
        }
        let response = client.execute(db, request).await.map_err(request_error)?;
        let projected = self.extract(client, response, handle.slot(), db).await?;
        client.check_catalogue_output(&projected)?;
        Ok(projected)
    }

    /// Validate the response shape, convert the numeric record into the
    /// named payload map and project the allowlisted fields.
    async fn extract(
        &self,
        client: &SessionClient,
        mut response: BatchResponse,
        slot: u64,
        db: &str,
    ) -> Result<Value, ShellError> {
        let result = response
            .results
            .get_mut(&OpSlot(slot))
            .ok_or(ShellError::Server)?;
        if result.skipped {
            return Err(ShellError::Server);
        }
        let records = std::mem::take(&mut result.records);
        // Exactly one record carrying the payload; anything else is a protocol
        // mismatch, reported as `Server` without echoing peer detail.
        let qv = {
            let mut iter = records.into_iter();
            let record = match (iter.next(), iter.next()) {
                (Some(record), None) => record,
                _ => return Err(ShellError::Server),
            };
            match record {
                QueryRecord::Direct(qv) => qv,
                QueryRecord::Result(DVal::Array(values), None) => self.result_array_map(&values)?,
                QueryRecord::TypedReply(reply) => {
                    self.typed_reply_map(client, reply.as_ref(), db).await?
                }
                _ => return Err(ShellError::Server),
            }
        };
        self.project(qv, db)
    }

    /// Convert the numeric admin `DVal::Array` echo (declaration order) of the
    /// flat catalogue list ops into the named payload map.
    fn result_array_map(&self, values: &[DVal]) -> Result<QueryValue, ShellError> {
        match self {
            Catalogue::Databases => {
                let [items] = values else {
                    return Err(ShellError::Server);
                };
                let mut fields = shamir_collections::new_map();
                fields.insert("databases".to_string(), string_list(items)?);
                Ok(QueryValue::Map(fields))
            }
            Catalogue::Repos => {
                let [items] = values else {
                    return Err(ShellError::Server);
                };
                let mut fields = shamir_collections::new_map();
                fields.insert("repos".to_string(), string_list(items)?);
                Ok(QueryValue::Map(fields))
            }
            Catalogue::Tables { .. } => {
                let [items, DVal::String(repo)] = values else {
                    return Err(ShellError::Server);
                };
                let mut fields = shamir_collections::new_map();
                fields.insert("tables".to_string(), string_list(items)?);
                fields.insert("repo".to_string(), QueryValue::Str(repo.clone()));
                Ok(QueryValue::Map(fields))
            }
            _ => Err(ShellError::Server),
        }
    }

    /// Convert one typed catalogue receipt into the named payload map the
    /// strict projections already validate.
    async fn typed_reply_map(
        &self,
        client: &SessionClient,
        reply: &TypedReplyDto,
        db: &str,
    ) -> Result<QueryValue, ShellError> {
        match (self, reply) {
            (
                Catalogue::DescribeRepo { .. },
                TypedReplyDto::RepoReceipt(RepoReceiptDto::DescribeRepo(receipt)),
            ) => {
                let mut fields = shamir_collections::new_map();
                fields.insert(
                    "describe_repo".to_string(),
                    QueryValue::Str(receipt.describe_repo.clone()),
                );
                fields.insert("repo".to_string(), QueryValue::Str(receipt.repo.clone()));
                fields.insert(
                    "engine".to_string(),
                    QueryValue::Str(receipt.engine.clone()),
                );
                fields.insert(
                    "durability".to_string(),
                    durability_value(&receipt.durability),
                );
                fields.insert(
                    "durability_override".to_string(),
                    match &receipt.durability_override {
                        Some(Some(policy)) => durability_value(policy),
                        _ => QueryValue::Null,
                    },
                );
                Ok(QueryValue::Map(fields))
            }
            (Catalogue::Indexes { repo, table }, TypedReplyDto::ListIndexes(receipt)) => {
                if receipt.target != 3 {
                    return Err(ShellError::Server);
                }
                let mut fields = shamir_collections::new_map();
                fields.insert("indexes".to_string(), index_list_value(&receipt.indexes));
                fields.insert("table".to_string(), QueryValue::Str(table.clone()));
                fields.insert("repo".to_string(), QueryValue::Str(repo.clone()));
                Ok(QueryValue::Map(fields))
            }
            (
                Catalogue::Functions { .. },
                TypedReplyDto::ListDirectory(ListDirectoryReceipt::Functions(entries)),
            ) => {
                let mut functions = Vec::with_capacity(entries.len());
                for entry in entries {
                    let mut item = shamir_collections::new_map();
                    item.insert("name".to_string(), QueryValue::Str(entry.name.clone()));
                    item.insert("kind".to_string(), QueryValue::Str(entry.kind.clone()));
                    functions.push(QueryValue::Map(item));
                }
                let mut fields = shamir_collections::new_map();
                fields.insert("functions".to_string(), QueryValue::List(functions));
                Ok(QueryValue::Map(fields))
            }
            (Catalogue::Describe { repo, .. }, TypedReplyDto::DescribeTable(receipt)) => {
                describe_table_map(client, db, repo, receipt).await
            }
            (
                Catalogue::Schema { repo, .. },
                TypedReplyDto::SchemaReceipt(SchemaReceiptDto::Get(receipt)),
            ) => get_schema_map(client, db, repo, receipt).await,
            _ => Err(ShellError::Server),
        }
    }

    /// Project the documented fields and check their observed server shapes.
    /// Repo durability maps are allowlisted separately; table description
    /// projects principal IDs from their wire bit patterns.
    fn project(&self, qv: QueryValue, db: &str) -> Result<Value, ShellError> {
        let mut fields = match qv {
            QueryValue::Map(fields) => fields,
            _ => return Err(ShellError::Server),
        };
        match self {
            Catalogue::Databases => {
                keep(&mut fields, &["databases"])?;
                require_str_list(&fields, "databases")?;
            }
            Catalogue::Repos => {
                keep(&mut fields, &["repos"])?;
                require_str_list(&fields, "repos")?;
            }
            Catalogue::DescribeRepo { repo } => {
                let budgets = project_repo(&mut fields, repo, db)?;
                let mut json = value(&QueryValue::Map(fields))?;
                write_budget_numbers(&mut json, budgets);
                return Ok(json);
            }
            Catalogue::Tables { .. } => {
                keep(&mut fields, &["tables", "repo"])?;
                require_str_list(&fields, "tables")?;
                require_str(&fields, "repo")?;
            }
            Catalogue::Indexes { .. } => {
                keep(&mut fields, &["indexes", "table", "repo"])?;
                check_index_list(&mut fields, "indexes")?;
                require_str(&fields, "table")?;
                require_str(&fields, "repo")?;
            }
            Catalogue::Functions { .. } => {
                keep(&mut fields, &["functions"])?;
                check_function_list(&mut fields, "functions")?;
            }
            Catalogue::Describe { .. } => {
                keep(
                    &mut fields,
                    &[
                        "describe_table",
                        "repo",
                        "schema",
                        "schema_version",
                        "indexes",
                        "validators",
                        "retention",
                        "buffer",
                        "owner",
                        "group",
                        "mode",
                    ],
                )?;
                require_str(&fields, "describe_table")?;
                require_str(&fields, "repo")?;
                check_map_list(&fields, "schema")?;
                require_int(&fields, "schema_version")?;
                check_index_list(&mut fields, "indexes")?;
                check_validator_list(&mut fields, "validators")?;
                check_map_or_null(&fields, "retention")?;
                check_map_or_null(&fields, "buffer")?;
                principal(&mut fields, "owner", false)?;
                principal(&mut fields, "group", true)?;
                require_int(&fields, "mode")?;
            }
            Catalogue::Schema { .. } => {
                keep(
                    &mut fields,
                    &["get_table_schema", "repo", "schema", "schema_version"],
                )?;
                require_str(&fields, "get_table_schema")?;
                require_str(&fields, "repo")?;
                check_map_list(&fields, "schema")?;
                require_int(&fields, "schema_version")?;
            }
        }
        value(&QueryValue::Map(fields))
    }
}

/// `DescribeRepo` calls the routing database `repo` in its response. Check
/// both echoed labels against the request and expose that label as `db`.
/// This view is for durability: omit the server-local path and the repository
/// replication identity (`lineage_id` and `history_epoch`).
fn project_repo(
    fields: &mut TMap<String, QueryValue>,
    repo: &str,
    db: &str,
) -> Result<(Option<u64>, Option<u64>), ShellError> {
    keep(
        fields,
        &[
            "describe_repo",
            "repo",
            "engine",
            "durability",
            "durability_override",
        ],
    )?;
    if fields.get("describe_repo").and_then(QueryValue::as_str) != Some(repo)
        || fields.get("repo").and_then(QueryValue::as_str) != Some(db)
        || !matches!(
            fields.get("engine").and_then(QueryValue::as_str),
            Some("in_memory" | "fjall" | "fjall_raw" | "hybrid")
        )
    {
        return Err(ShellError::Server);
    }
    let durability_budget = check_durability(fields, "durability", true)?;
    let override_budget = check_durability(fields, "durability_override", false)?;
    let db_label = fields.shift_remove("repo").ok_or(ShellError::Server)?;
    fields.insert("db".into(), db_label);
    Ok((durability_budget, override_budget))
}

/// `effective_durability_record` and `durability_to_record` share the same
/// serializer. The configured override may be null or sparse. The effective
/// policy requires the three enum leaves; a zero budget is omitted upstream.
fn check_durability(
    fields: &mut TMap<String, QueryValue>,
    key: &str,
    effective: bool,
) -> Result<Option<u64>, ShellError> {
    let policy = match fields.get_mut(key) {
        Some(QueryValue::Map(policy)) => policy,
        Some(QueryValue::Null) if !effective => return Ok(None),
        _ => return Err(ShellError::Server),
    };
    const MODES: [(&str, &[&str]); 3] = [
        ("wal_commit", &["buffered", "synced"]),
        (
            "on_wal_retention_exceeded",
            &["refuse_writes", "declare_gap"],
        ),
        ("replication_serve", &["durable", "completed_reseed"]),
    ];
    const BUDGET: &str = "wal_retention_max_bytes";
    const JOURNAL_LIMITS: [&str; 2] = [
        "changelog_retention_max_age_secs",
        "changelog_retention_max_bytes",
    ];
    policy.retain(|key, _| {
        key == BUDGET
            || JOURNAL_LIMITS.contains(&key.as_str())
            || MODES.iter().any(|(name, _)| key == *name)
    });
    for (name, allowed) in MODES {
        match policy.get(name) {
            Some(QueryValue::Str(mode)) if allowed.contains(&mode.as_str()) => {}
            None if !effective => {}
            _ => return Err(ShellError::Server),
        }
    }
    match policy.get(BUDGET) {
        None => Ok(None),
        // A budget above `i64::MAX` arrives as `Big`; an earlier server sent
        // it as a decimal string (ASCII digits only, checked). Zero and
        // overflowing text keep the typed error. The single parsed result
        // is emitted as a JSON number by write_budget_numbers.
        Some(QueryValue::Int(n)) if *n > 0 => Ok(Some(*n as u64)),
        Some(QueryValue::Big(n)) => match n.to_string().parse::<u64>() {
            Ok(parsed) if parsed > 0 => Ok(Some(parsed)),
            _ => Err(ShellError::Server),
        },
        Some(QueryValue::Str(text)) if is_ascii_decimal(text) => {
            // Digits-only input can only fail here on overflow.
            let parsed: u64 = text.parse().map_err(|_| ShellError::Server)?;
            if parsed == 0 {
                Err(ShellError::Server)
            } else {
                Ok(Some(parsed))
            }
        }
        Some(_) => Err(ShellError::Server),
    }
}

/// Non-empty ASCII digits only (`u64::from_str` would admit `+`).
fn is_ascii_decimal(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// Write ONLY the parsed `wal_retention_max_bytes` budgets — the only u64
/// fields of the description — as JSON numbers over the generic rendering.
fn write_budget_numbers(json: &mut Value, budgets: (Option<u64>, Option<u64>)) {
    let Some(obj) = json.as_object_mut() else {
        return;
    };
    for (key, parsed) in [
        ("durability", budgets.0),
        ("durability_override", budgets.1),
    ] {
        if let Some(parsed) = parsed {
            if let Some(policy) = obj.get_mut(key).and_then(Value::as_object_mut) {
                policy.insert("wal_retention_max_bytes".into(), Value::from(parsed));
            }
        }
    }
}

fn string_list(item: &DVal) -> Result<QueryValue, ShellError> {
    let DVal::Array(items) = item else {
        return Err(ShellError::Server);
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let DVal::String(text) = item else {
            return Err(ShellError::Server);
        };
        out.push(QueryValue::Str(text.clone()));
    }
    Ok(QueryValue::List(out))
}

fn durability_mode<T>(
    mode: Option<Option<T>>,
    render: impl Fn(T) -> &'static str,
) -> Option<QueryValue> {
    match mode {
        Some(Some(value)) => Some(QueryValue::Str(render(value).to_string())),
        _ => None,
    }
}

fn durability_value(policy: &RepoDurability) -> QueryValue {
    let mut fields = shamir_collections::new_map();
    if let Some(value) = durability_mode(policy.wal_commit, |mode| match mode {
        RepoWalCommit::Buffered => "buffered",
        RepoWalCommit::Synced => "synced",
    }) {
        fields.insert("wal_commit".to_string(), value);
    }
    if let Some(Some(bytes)) = policy.wal_retention_max_bytes {
        if bytes > 0 {
            fields.insert(
                "wal_retention_max_bytes".to_string(),
                QueryValue::Str(bytes.to_string()),
            );
        }
    }
    if let Some(value) = durability_mode(policy.on_wal_retention_exceeded, |mode| match mode {
        RepoRetentionOverflow::RefuseWrites => "refuse_writes",
        RepoRetentionOverflow::DeclareGap => "declare_gap",
    }) {
        fields.insert("on_wal_retention_exceeded".to_string(), value);
    }
    if let Some(value) = durability_mode(policy.replication_serve, |mode| match mode {
        RepoReplicationServe::Durable => "durable",
        RepoReplicationServe::CompletedReseed => "completed_reseed",
    }) {
        fields.insert("replication_serve".to_string(), value);
    }
    for (name, limit) in [
        (
            "changelog_retention_max_age_secs",
            policy.changelog_retention_max_age_secs,
        ),
        (
            "changelog_retention_max_bytes",
            policy.changelog_retention_max_bytes,
        ),
    ] {
        if let Some(Some(limit)) = limit {
            if let Ok(limit) = i64::try_from(limit) {
                fields.insert(name.to_string(), QueryValue::Int(limit));
            } else {
                fields.insert(name.to_string(), QueryValue::Str(limit.to_string()));
            }
        }
    }
    QueryValue::Map(fields)
}

fn index_entry_value(entry: &SchemaIndexEntry) -> QueryValue {
    let mut fields = shamir_collections::new_map();
    fields.insert("name".to_string(), QueryValue::Str(entry.name.clone()));
    fields.insert("unique".to_string(), QueryValue::Bool(entry.unique));
    if let Some(kind) = &entry.kind {
        fields.insert("kind".to_string(), QueryValue::Str(kind.clone()));
    }
    QueryValue::Map(fields)
}

fn index_list_value(indexes: &[SchemaIndexEntry]) -> QueryValue {
    QueryValue::List(indexes.iter().map(index_entry_value).collect())
}

fn validator_list_value(validators: &[ValidatorBindingDto]) -> QueryValue {
    let items = validators
        .iter()
        .map(|binding| {
            let mut fields = shamir_collections::new_map();
            fields.insert(
                "validator_id".to_string(),
                QueryValue::Str(binding.validator_id.clone()),
            );
            fields.insert(
                "priority".to_string(),
                QueryValue::Int(i64::from(binding.priority)),
            );
            QueryValue::Map(fields)
        })
        .collect();
    QueryValue::List(items)
}

fn u64_int(value: u64) -> Result<QueryValue, ShellError> {
    i64::try_from(value)
        .map(QueryValue::Int)
        .map_err(|_| ShellError::Server)
}

fn number_int<T>(value: T) -> Result<QueryValue, ShellError>
where
    T: TryInto<i64>,
{
    value
        .try_into()
        .map(QueryValue::Int)
        .map_err(|_| ShellError::Server)
}

fn retention_value(retention: &Retention) -> Result<QueryValue, ShellError> {
    let mut fields = shamir_collections::new_map();
    if let Some(value) = retention.max_age_secs {
        fields.insert("max_age_secs".to_string(), u64_int(value)?);
    }
    if let Some(value) = retention.max_count {
        fields.insert("max_count".to_string(), u64_int(value)?);
    }
    if let Some(value) = retention.min_count {
        fields.insert("min_count".to_string(), u64_int(value)?);
    }
    Ok(QueryValue::Map(fields))
}

fn buffer_value(buffer: &BufferConfigDto) -> Result<QueryValue, ShellError> {
    let mut fields = shamir_collections::new_map();
    fields.insert("max_bytes".to_string(), number_int(buffer.max_bytes)?);
    fields.insert("max_entries".to_string(), number_int(buffer.max_entries)?);
    if let Some(ttl) = buffer.ttl_ms {
        fields.insert("ttl_ms".to_string(), u64_int(ttl)?);
    }
    fields.insert(
        "flush_interval_ms".to_string(),
        u64_int(buffer.flush_interval_ms)?,
    );
    fields.insert(
        "flush_batch_size".to_string(),
        number_int(buffer.flush_batch_size)?,
    );
    Ok(QueryValue::Map(fields))
}

fn principal_value(
    principal: &Option<Option<String>>,
    allow_null: bool,
) -> Result<QueryValue, ShellError> {
    match principal {
        Some(Some(text)) if text.as_str() == "System" => Ok(QueryValue::Str("System".to_string())),
        Some(Some(text)) => {
            let id: u64 = text.parse().map_err(|_| ShellError::Server)?;
            u64_int(id)
        }
        None | Some(None) if allow_null => Ok(QueryValue::Null),
        _ => Err(ShellError::Server),
    }
}

fn schema_rule_value(
    client: &SessionClient,
    db: &str,
    repo: &str,
    rule: &FieldRuleDto,
) -> Result<QueryValue, ShellError> {
    let mut path = Vec::with_capacity(rule.path.segments().len());
    for segment in rule.path.segments() {
        let name = client
            .field_name(db, repo, segment.get())
            .ok_or(ShellError::Server)?;
        path.push(QueryValue::Str(name));
    }
    let mut fields = shamir_collections::new_map();
    fields.insert("path".to_string(), QueryValue::List(path));
    fields.insert("type".to_string(), QueryValue::Str(rule.r#type.clone()));
    if rule.keyset_safe {
        fields.insert("keyset_safe".to_string(), QueryValue::Bool(true));
    }
    let constraints = &rule.constraints;
    for (key, value) in [
        ("required", constraints.required),
        ("nullable", constraints.nullable),
        ("unsigned", constraints.unsigned),
        ("unique", constraints.unique),
    ] {
        if let Some(flag) = value {
            fields.insert(key.to_string(), QueryValue::Bool(flag));
        }
    }
    for (key, value) in [
        ("array_of", constraints.array_of.as_ref()),
        ("scalar", constraints.scalar.as_ref()),
        ("format", constraints.format.as_ref()),
    ] {
        if let Some(text) = value {
            fields.insert(key.to_string(), QueryValue::Str(text.clone()));
        }
    }
    for (key, value) in [
        ("len", constraints.len),
        ("max_len", constraints.max_len),
        ("min_len", constraints.min_len),
    ] {
        if let Some(number) = value {
            fields.insert(key.to_string(), u64_int(number)?);
        }
    }
    Ok(QueryValue::Map(fields))
}

fn schema_list_value(
    client: &SessionClient,
    db: &str,
    repo: &str,
    rules: &[FieldRuleDto],
) -> Result<QueryValue, ShellError> {
    let mut items = Vec::with_capacity(rules.len());
    for rule in rules {
        items.push(schema_rule_value(client, db, repo, rule)?);
    }
    Ok(QueryValue::List(items))
}

async fn describe_table_map(
    client: &SessionClient,
    db: &str,
    repo: &str,
    receipt: &DescribeTableReceipt,
) -> Result<QueryValue, ShellError> {
    client.refresh_repo(db, repo).await?;
    let mut fields = shamir_collections::new_map();
    fields.insert(
        "describe_table".to_string(),
        QueryValue::Str(receipt.table.clone()),
    );
    fields.insert("repo".to_string(), QueryValue::Str(receipt.repo.clone()));
    fields.insert(
        "schema".to_string(),
        schema_list_value(client, db, repo, &receipt.schema)?,
    );
    fields.insert(
        "schema_version".to_string(),
        u64_int(receipt.schema_version)?,
    );
    fields.insert("indexes".to_string(), index_list_value(&receipt.indexes));
    fields.insert(
        "validators".to_string(),
        validator_list_value(&receipt.validators),
    );
    fields.insert(
        "retention".to_string(),
        match &receipt.retention {
            Some(Some(retention)) => retention_value(retention)?,
            _ => QueryValue::Null,
        },
    );
    fields.insert(
        "buffer".to_string(),
        match &receipt.buffer {
            Some(Some(buffer)) => buffer_value(buffer)?,
            _ => QueryValue::Null,
        },
    );
    fields.insert("owner".to_string(), principal_value(&receipt.owner, false)?);
    fields.insert("group".to_string(), principal_value(&receipt.group, true)?);
    let mode = match &receipt.mode {
        Some(Some(mode)) => QueryValue::Int(i64::from(*mode)),
        _ => return Err(ShellError::Server),
    };
    fields.insert("mode".to_string(), mode);
    Ok(QueryValue::Map(fields))
}

async fn get_schema_map(
    client: &SessionClient,
    db: &str,
    repo: &str,
    receipt: &SchemaGetReceipt,
) -> Result<QueryValue, ShellError> {
    client.refresh_repo(db, repo).await?;
    let mut fields = shamir_collections::new_map();
    fields.insert(
        "get_table_schema".to_string(),
        QueryValue::Str(receipt.table.clone()),
    );
    fields.insert("repo".to_string(), QueryValue::Str(receipt.repo.clone()));
    fields.insert(
        "schema".to_string(),
        schema_list_value(client, db, repo, &receipt.schema)?,
    );
    fields.insert(
        "schema_version".to_string(),
        u64_int(receipt.schema_version)?,
    );
    Ok(QueryValue::Map(fields))
}

/// Response alias for the single-op batch.
const RESULT_ALIAS: &str = "result";

/// Keep only `keys` in the payload map; a missing allowlisted key is a
/// shape violation (the observed server always emits every key).
fn keep(fields: &mut TMap<String, QueryValue>, keys: &[&str]) -> Result<(), ShellError> {
    fields.retain(|k, _| keys.contains(&k.as_str()));
    for &key in keys {
        if !fields.contains_key(key) {
            return Err(ShellError::Server);
        }
    }
    Ok(())
}

fn require_str(fields: &TMap<String, QueryValue>, key: &str) -> Result<(), ShellError> {
    match fields.get(key) {
        Some(QueryValue::Str(_)) => Ok(()),
        _ => Err(ShellError::Server),
    }
}

fn require_int(fields: &TMap<String, QueryValue>, key: &str) -> Result<(), ShellError> {
    match fields.get(key) {
        Some(QueryValue::Int(_)) => Ok(()),
        _ => Err(ShellError::Server),
    }
}

fn require_str_list(fields: &TMap<String, QueryValue>, key: &str) -> Result<(), ShellError> {
    match fields.get(key) {
        Some(QueryValue::List(items)) => {
            if items.iter().all(|i| matches!(i, QueryValue::Str(_))) {
                Ok(())
            } else {
                Err(ShellError::Server)
            }
        }
        _ => Err(ShellError::Server),
    }
}

/// `List` whose elements are all objects.
fn check_map_list(fields: &TMap<String, QueryValue>, key: &str) -> Result<(), ShellError> {
    match fields.get(key) {
        Some(QueryValue::List(items)) => {
            if items.iter().all(|i| matches!(i, QueryValue::Map(_))) {
                Ok(())
            } else {
                Err(ShellError::Server)
            }
        }
        _ => Err(ShellError::Server),
    }
}

/// Object or null (retention/buffer are null when unset).
fn check_map_or_null(fields: &TMap<String, QueryValue>, key: &str) -> Result<(), ShellError> {
    match fields.get(key) {
        Some(QueryValue::Map(_)) | Some(QueryValue::Null) => Ok(()),
        _ => Err(ShellError::Server),
    }
}

/// Index entries in place: only `name`/`unique`/`kind` survive; `name`
/// (`Str`) and `unique` (`Bool`) are always present, `kind` (`Str`) is
/// optional (`admin_list.rs`/`admin_describe.rs` emit plain and unique
/// indexes without it).
fn check_index_list(fields: &mut TMap<String, QueryValue>, key: &str) -> Result<(), ShellError> {
    let items = match fields.get_mut(key) {
        Some(QueryValue::List(items)) => items,
        _ => return Err(ShellError::Server),
    };
    for item in items.iter_mut() {
        let entry = match item {
            QueryValue::Map(entry) => entry,
            _ => return Err(ShellError::Server),
        };
        entry.retain(|k, _| matches!(k.as_str(), "name" | "unique" | "kind"));
        require_str(entry, "name")?;
        match entry.get("unique") {
            Some(QueryValue::Bool(_)) => {}
            _ => return Err(ShellError::Server),
        }
        match entry.get("kind") {
            None | Some(QueryValue::Str(_)) => {}
            Some(_) => return Err(ShellError::Server),
        }
    }
    Ok(())
}

/// Function entries in place: `name` and `kind`, both `Str`.
fn check_function_list(fields: &mut TMap<String, QueryValue>, key: &str) -> Result<(), ShellError> {
    let items = match fields.get_mut(key) {
        Some(QueryValue::List(items)) => items,
        _ => return Err(ShellError::Server),
    };
    for item in items.iter_mut() {
        let entry = match item {
            QueryValue::Map(entry) => entry,
            _ => return Err(ShellError::Server),
        };
        entry.retain(|k, _| matches!(k.as_str(), "name" | "kind"));
        require_str(entry, "name")?;
        require_str(entry, "kind")?;
    }
    Ok(())
}

/// Validator bindings in place: `validator_id` (`Str`) and `priority`
/// (`Int`) (`admin_describe.rs:137-147`).
fn check_validator_list(
    fields: &mut TMap<String, QueryValue>,
    key: &str,
) -> Result<(), ShellError> {
    let items = match fields.get_mut(key) {
        Some(QueryValue::List(items)) => items,
        _ => return Err(ShellError::Server),
    };
    for item in items.iter_mut() {
        let entry = match item {
            QueryValue::Map(entry) => entry,
            _ => return Err(ShellError::Server),
        };
        entry.retain(|k, _| matches!(k.as_str(), "validator_id" | "priority"));
        require_str(entry, "validator_id")?;
        require_int(entry, "priority")?;
    }
    Ok(())
}

/// Principal id projection in place (`admin_describe.rs:199-213`): a real
/// owner/group is the u64 principal id carried as the `Int` bit pattern,
/// rendered as its unsigned decimal string; the `System` owner is the only
/// special text and passes through unchanged; `group` may be null
/// (unknown). Any other shape is a violation.
fn principal(
    fields: &mut TMap<String, QueryValue>,
    key: &str,
    allow_null: bool,
) -> Result<(), ShellError> {
    let entry = fields.get_mut(key).ok_or(ShellError::Server)?;
    match entry {
        QueryValue::Int(id) => {
            let rendered = (*id as u64).to_string();
            *entry = QueryValue::Str(rendered);
        }
        QueryValue::Str(text) if text == "System" => {}
        QueryValue::Null if allow_null => {}
        _ => return Err(ShellError::Server),
    }
    Ok(())
}

#[cfg(test)]
#[path = "../../tests/commands/catalogue_budget_tests.rs"]
mod catalogue_budget_tests;
