//! Stored functions and validators.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde_json::{json, Map, Value};
use shamir_client::{
    DescribeFunctionReceipt, DescribeFunctionState, FunctionTierKind, FunctionTierMode,
    FunctionUpgradeState,
};
use shamir_query_builder::ddl;
use shamir_query_types::batch::BatchOp;
use shamir_query_types::write::DVal;
use shamir_query_types::WriteOp;

use super::plan::{echo, load, send, Guard, Plan, Refusal, Reply, Work};
use crate::shell::commands::data::document::{read_file, Literal};
use crate::shell::connect::{request_error, SessionClient};
use crate::shell::output::{self, ShellError};

/// The first bytes of a WASM module.
const WASM_MAGIC: &[u8] = b"\0asm";

#[derive(clap::Subcommand)]
pub(in crate::shell) enum FunctionCli {
    /// List functions, optionally restricted to a folder.
    List {
        folder: Option<String>,
    },
    /// Create a function from a `.wasm` module or a source file.
    Create(Box<FunctionCreate>),
    /// Run the admission checks on a module without storing it.
    Check {
        #[arg(long, value_name = "PATH")]
        file: String,
        #[arg(long, value_name = "LANG")]
        lang: Option<String>,
        #[arg(long, value_name = "MODE")]
        optimize: Option<String>,
    },
    Describe {
        name: String,
    },
    /// Write out the module, source and hash of a function.
    Export {
        name: String,
        #[arg(long, value_name = "PATH")]
        out: Option<String>,
        #[arg(long, value_name = "PATH")]
        source_out: Option<String>,
    },
    Drop {
        name: String,
        #[arg(long)]
        if_exists: bool,
        #[arg(long)]
        yes: bool,
    },
    Rename {
        name: String,
        to: String,
        #[arg(long)]
        yes: bool,
    },
    /// Change the optimisation mode.
    Alter {
        name: String,
        #[arg(long, value_name = "MODE")]
        optimize: String,
        #[arg(long)]
        yes: bool,
    },
    /// List the function folders.
    Folders,
    FolderCreate {
        path: String,
        #[arg(long)]
        yes: bool,
    },
    FolderRename {
        path: String,
        to: String,
        #[arg(long)]
        yes: bool,
    },
    /// Invoke a stored function.
    Call {
        name: String,
        #[arg(long, default_value = "main", value_name = "REPO")]
        repo: String,
        /// A JSON list of arguments.
        #[arg(long, value_name = "PATH")]
        file: Option<String>,
        #[arg(long)]
        yes: bool,
    },
}

#[derive(clap::Args)]
pub(in crate::shell) struct FunctionCreate {
    name: String,
    #[arg(long, value_name = "PATH")]
    file: String,
    #[arg(long, value_name = "LANG")]
    lang: Option<String>,
    /// Replace an existing function.
    #[arg(long)]
    replace: bool,
    #[arg(long, value_name = "V")]
    visibility: Option<String>,
    #[arg(long, value_name = "MODE")]
    security: Option<String>,
    #[arg(long = "secret-grant", value_name = "NAME")]
    secret_grants: Vec<String>,
    #[arg(long = "net-grant", value_name = "HOST")]
    net_grants: Vec<String>,
    #[arg(long, value_name = "MODE")]
    optimize: Option<String>,
    #[arg(long)]
    yes: bool,
}

#[derive(clap::Subcommand)]
pub(in crate::shell) enum ValidatorCli {
    /// Create a validator from a `.wasm` module or a source file.
    Create {
        name: String,
        #[arg(long, value_name = "PATH")]
        file: String,
        #[arg(long, value_name = "LANG")]
        lang: Option<String>,
        #[arg(long)]
        replace: bool,
        #[arg(long)]
        yes: bool,
    },
    Check {
        #[arg(long, value_name = "PATH")]
        file: String,
        #[arg(long, value_name = "LANG")]
        lang: Option<String>,
        #[arg(long, value_name = "MODE")]
        optimize: Option<String>,
    },
    Drop {
        name: String,
        #[arg(long)]
        if_exists: bool,
        #[arg(long)]
        yes: bool,
    },
    Rename {
        name: String,
        to: String,
        #[arg(long)]
        yes: bool,
    },
    /// Run a validator on the writes of a table.
    Bind {
        name: String,
        repo: String,
        table: String,
        #[arg(
            long = "on",
            value_name = "OPS",
            value_delimiter = ',',
            required = true
        )]
        on: Vec<String>,
        #[arg(long, value_name = "N")]
        priority: Option<u16>,
        #[arg(long)]
        yes: bool,
    },
    Unbind {
        name: String,
        repo: String,
        table: String,
        #[arg(long)]
        yes: bool,
    },
    /// All validators, or those bound to one table.
    List {
        repo: Option<String>,
        table: Option<String>,
    },
}

/// Stored-code work that is not one ready batch operation.
pub(in crate::shell) enum CodeWork {
    Describe {
        name: String,
    },
    Export {
        name: String,
        out: Option<String>,
        source_out: Option<String>,
    },
    Folders,
    Call {
        name: String,
        repo: String,
        args: Vec<Literal>,
    },
    Bind {
        name: String,
        repo: String,
        table: String,
        ops: Vec<WriteOp>,
        priority: u16,
    },
    Unbind {
        name: String,
        repo: String,
        table: String,
    },
    Validators {
        scope: Option<(String, String)>,
    },
}

/// A module file: WASM travels as base64, anything else is source text.
enum Module {
    Wasm(String),
    Source(String),
}

fn module(path: &str) -> Result<Module, Refusal> {
    let bytes = read_file(path)?;
    if bytes.starts_with(WASM_MAGIC) {
        return Ok(Module::Wasm(STANDARD.encode(&bytes)));
    }
    String::from_utf8(bytes)
        .map(Module::Source)
        .map_err(|_| Refusal::document("the module is neither WASM nor UTF-8 source"))
}

/// The one language the server accepts for source text: `shamir`, compiled
/// in-process. The server does not build Rust any more.
const SOURCE_LANG: &str = "shamir";

/// The explicit language a source file must name.
pub(in crate::shell) fn source_lang(
    lang: Option<&str>,
    what: &str,
) -> Result<&'static str, Refusal> {
    match lang {
        Some(SOURCE_LANG) => Ok(SOURCE_LANG),
        Some("rust") => Err(Refusal::document(
            "the server does not build Rust source; build the module yourself \
             (cargo build --target wasm32-unknown-unknown --release) and pass \
             the .wasm file",
        )),
        Some(other) => Err(Refusal::document(format!(
            "unknown source language {other:?} for {what}; \
             the accepted language for source is \"{SOURCE_LANG}\""
        ))),
        None => Err(Refusal::document(format!(
            "{what} needs an explicit language for a source file (--lang {SOURCE_LANG})"
        ))),
    }
}

/// A WASM module is `wasm`; naming any other language is refused.
pub(in crate::shell) fn wasm_lang(lang: Option<&str>) -> Result<(), Refusal> {
    match lang {
        None | Some("wasm") => Ok(()),
        Some("rust") => Err(Refusal::document(
            "a WASM module is not Rust source; pass the .wasm file without --lang",
        )),
        Some(other) => Err(Refusal::document(format!(
            "unknown language {other:?} for a WASM module; \
             omit --lang or pass --lang wasm"
        ))),
    }
}

fn check_op(
    file: &str,
    lang: Option<String>,
    optimize: Option<String>,
) -> Result<BatchOp, Refusal> {
    let mut check = ddl::check_function();
    check = match module(file)? {
        Module::Wasm(wasm) => {
            wasm_lang(lang.as_deref())?;
            check.wasm(wasm)
        }
        Module::Source(source) => {
            check.source(source_lang(lang.as_deref(), "function check")?, source)
        }
    };
    if let Some(optimize) = optimize {
        check = check.optimize(optimize);
    }
    Ok(check.build().map_err(|_| ShellError::Usage)?)
}

/// Exports never overwrite a file.
fn free_path(path: Option<&str>) -> Result<(), ShellError> {
    match path {
        Some(path) if path.is_empty() || Path::new(path).exists() => Err(ShellError::OutputFile),
        _ => Ok(()),
    }
}

fn write_new(path: &str, bytes: &[u8]) -> Result<(), ShellError> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|_| ShellError::OutputFile)?;
    file.write_all(bytes).map_err(|_| ShellError::OutputFile)
}

fn code_plan(id: &'static str, op: &'static str, guard: Guard, work: CodeWork) -> Plan {
    Plan {
        id,
        op,
        guard,
        needs_db: true,
        work: Work::Code(Box::new(work)),
    }
}

fn segments(path: &str) -> Result<Vec<String>, ShellError> {
    let parts: Vec<String> = path.split('/').map(str::to_owned).collect();
    if parts.iter().any(String::is_empty) {
        return Err(ShellError::Usage);
    }
    Ok(parts)
}

fn write_ops(names: &[String]) -> Result<Vec<WriteOp>, ShellError> {
    names
        .iter()
        .map(|name| match name.as_str() {
            "insert" => Ok(WriteOp::Insert),
            "update" => Ok(WriteOp::Update),
            "upsert" => Ok(WriteOp::Upsert),
            "delete" => Ok(WriteOp::Delete),
            _ => Err(ShellError::Usage),
        })
        .collect()
}

impl FunctionCli {
    pub(in crate::shell) fn id(&self) -> &'static str {
        match self {
            Self::List { .. } => "function list",
            Self::Create(_) => "function create",
            Self::Check { .. } => "function check",
            Self::Describe { .. } => "function describe",
            Self::Export { .. } => "function export",
            Self::Drop { .. } => "function drop",
            Self::Rename { .. } => "function rename",
            Self::Alter { .. } => "function alter",
            Self::Folders => "function folders",
            Self::FolderCreate { .. } => "function folder-create",
            Self::FolderRename { .. } => "function folder-rename",
            Self::Call { .. } => "function call",
        }
    }

    /// Plan everything but `function list`, which the catalogue worker runs.
    pub(in crate::shell) fn plan(self) -> Result<Plan, Refusal> {
        let id = self.id();
        Ok(match self {
            Self::List { .. } => return Err(ShellError::Usage.into()),
            Self::Create(create) => create.plan(id)?,
            Self::Check {
                file,
                lang,
                optimize,
            } => Plan::admin(
                id,
                "CheckFunction",
                Guard::Read,
                check_op(&file, lang, optimize)?,
                Reply::Fields("check_function"),
            ),
            Self::Describe { name } => code_plan(
                id,
                "DescribeFunction",
                Guard::Read,
                CodeWork::Describe { name },
            ),
            Self::Export {
                name,
                out,
                source_out,
            } => {
                free_path(out.as_deref())?;
                free_path(source_out.as_deref())?;
                let work = CodeWork::Export {
                    name,
                    out,
                    source_out,
                };
                code_plan(id, "ExportFunction", Guard::Read, work)
            }
            Self::Drop {
                name,
                if_exists,
                yes,
            } => {
                let loss = format!("the function {name}: its stored module and source");
                let mut drop = ddl::drop_function(name).hmac(String::new());
                if if_exists {
                    drop = drop.if_exists();
                }
                Plan::admin(
                    id,
                    "DropFunction",
                    Guard::Destroy { yes, loss },
                    drop.build().map_err(|_| ShellError::Usage)?,
                    Reply::Ack,
                )
            }
            Self::Rename { name, to, yes } => Plan::admin(
                id,
                "RenameFunction",
                Guard::Change { yes },
                ddl::rename_function(name, to),
                Reply::Ack,
            ),
            Self::Alter {
                name,
                optimize,
                yes,
            } => Plan::admin(
                id,
                "AlterFunction",
                Guard::Change { yes },
                ddl::alter_function(name, optimize),
                Reply::Fields("alter_function"),
            ),
            Self::Folders => code_plan(id, "List", Guard::Read, CodeWork::Folders),
            Self::FolderCreate { path, yes } => Plan::admin(
                id,
                "CreateFunctionFolder",
                Guard::Change { yes },
                ddl::create_function_folder(segments(&path)?),
                Reply::Ack,
            ),
            Self::FolderRename { path, to, yes } => Plan::admin(
                id,
                "RenameFunctionFolder",
                Guard::Change { yes },
                ddl::rename_function_folder(segments(&path)?, segments(&to)?),
                Reply::Ack,
            ),
            Self::Call {
                name,
                repo,
                file,
                yes,
            } => {
                let args = match file {
                    Some(path) => load::<Vec<Literal>>(&path)?,
                    None => Vec::new(),
                };
                let work = CodeWork::Call { name, repo, args };
                code_plan(id, "Call", Guard::Change { yes }, work)
            }
        })
    }
}

impl FunctionCreate {
    fn plan(self, id: &'static str) -> Result<Plan, Refusal> {
        let FunctionCreate {
            name,
            file,
            lang,
            replace,
            visibility,
            security,
            secret_grants,
            net_grants,
            optimize,
            yes,
        } = self;
        let mut create = ddl::create_function(name.clone());
        create = match module(&file)? {
            Module::Wasm(wasm) => {
                wasm_lang(lang.as_deref())?;
                create.wasm(wasm)
            }
            Module::Source(source) => {
                create.source(source_lang(lang.as_deref(), "function create")?, source)
            }
        };
        if let Some(visibility) = visibility {
            create = create.visibility(visibility);
        }
        if let Some(security) = security {
            create = create.security(security);
        }
        if let Some(optimize) = optimize {
            create = create.optimize(optimize);
        }
        create = create.secret_grants(secret_grants).net_grants(net_grants);
        let guard = if replace {
            create = create.replace();
            Guard::Destroy {
                yes,
                loss: format!(
                    "the stored module and source of the function {name}; the old version is lost",
                ),
            }
        } else {
            Guard::Change { yes }
        };
        let op = create
            .hmac(String::new())
            .build()
            .map_err(|_| ShellError::Usage)?;
        Ok(Plan::admin(id, "CreateFunction", guard, op, Reply::Ack))
    }
}

impl ValidatorCli {
    pub(in crate::shell) fn id(&self) -> &'static str {
        match self {
            Self::Create { .. } => "validator create",
            Self::Check { .. } => "validator check",
            Self::Drop { .. } => "validator drop",
            Self::Rename { .. } => "validator rename",
            Self::Bind { .. } => "validator bind",
            Self::Unbind { .. } => "validator unbind",
            Self::List { .. } => "validator list",
        }
    }

    pub(in crate::shell) fn plan(self) -> Result<Plan, Refusal> {
        let id = self.id();
        Ok(match self {
            Self::Create {
                name,
                file,
                lang,
                replace,
                yes,
            } => {
                let mut create = ddl::create_validator(name.clone());
                create = match module(&file)? {
                    Module::Wasm(wasm) => {
                        wasm_lang(lang.as_deref())?;
                        create.wasm(wasm)
                    }
                    Module::Source(source) => {
                        create.source(source_lang(lang.as_deref(), "validator create")?, source)
                    }
                };
                let guard = if replace {
                    create = create.replace();
                    Guard::Destroy {
                        yes,
                        loss: format!("the stored module of the validator {name}"),
                    }
                } else {
                    Guard::Change { yes }
                };
                let op = create
                    .hmac(String::new())
                    .build()
                    .map_err(|_| ShellError::Usage)?;
                Plan::admin(id, "CreateValidator", guard, op, Reply::Ack)
            }
            Self::Check {
                file,
                lang,
                optimize,
            } => Plan::admin(
                id,
                "CheckFunction",
                Guard::Read,
                check_op(&file, lang, optimize)?,
                Reply::Fields("check_function"),
            ),
            Self::Drop {
                name,
                if_exists,
                yes,
            } => {
                let loss = format!("the validator {name}: its stored module");
                let mut drop = ddl::drop_validator(name).hmac(String::new());
                if if_exists {
                    drop = drop.if_exists();
                }
                Plan::admin(
                    id,
                    "DropValidator",
                    Guard::Destroy { yes, loss },
                    drop.build().map_err(|_| ShellError::Usage)?,
                    Reply::Ack,
                )
            }
            Self::Rename { name, to, yes } => Plan::admin(
                id,
                "RenameValidator",
                Guard::Change { yes },
                ddl::rename_validator(name, to),
                Reply::Ack,
            ),
            Self::Bind {
                name,
                repo,
                table,
                on,
                priority,
                yes,
            } => {
                let work = CodeWork::Bind {
                    name,
                    repo,
                    table,
                    ops: write_ops(&on)?,
                    priority: priority.unwrap_or(1500),
                };
                code_plan(id, "BindValidator", Guard::Change { yes }, work)
            }
            Self::Unbind {
                name,
                repo,
                table,
                yes,
            } => {
                let work = CodeWork::Unbind { name, repo, table };
                code_plan(id, "UnbindValidator", Guard::Change { yes }, work)
            }
            Self::List { repo, table } => {
                let scope = match (repo, table) {
                    (Some(repo), Some(table)) => Some((repo, table)),
                    (None, None) => None,
                    _ => return Err(ShellError::Usage.into()),
                };
                let work = CodeWork::Validators { scope };
                code_plan(id, "ListValidators", Guard::Read, work)
            }
        })
    }
}

impl CodeWork {
    /// cancel-safe: NO — the change or call may already have run.
    pub(super) async fn run(self, client: &SessionClient, db: &str) -> Result<Value, ShellError> {
        let sdk = client.sdk();
        match self {
            Self::Describe { name } => {
                let receipt = sdk
                    .describe_function(db, &name)
                    .await
                    .map_err(request_error)?;
                Ok(description(receipt))
            }
            Self::Export {
                name,
                out,
                source_out,
            } => export(client, db, name, out, source_out).await,
            Self::Folders => {
                let folders = sdk.list_function_folders(db).await.map_err(request_error)?;
                Ok(json!({
                    "folders": folders
                        .iter()
                        .map(|folder| output::sanitize(folder))
                        .collect::<Vec<_>>(),
                }))
            }
            Self::Call { name, repo, args } => {
                let value = sdk
                    .call(db, &repo, &name, args.into_iter().map(|arg| arg.0))
                    .await
                    .map_err(request_error)?;
                Ok(json!({ "value": output::value(&value)? }))
            }
            Self::Bind {
                name,
                repo,
                table,
                ops,
                priority,
            } => {
                let op = ddl::bind_validator(name, table)
                    .db(db)
                    .repo(repo)
                    .ops(ops)
                    .priority(priority)
                    .build();
                send(client, db, op).await?;
                Ok(json!({ "ok": true }))
            }
            Self::Unbind { name, repo, table } => {
                let op = ddl::unbind_validator(name, table).db(db).repo(repo).build();
                send(client, db, op).await?;
                Ok(json!({ "ok": true }))
            }
            Self::Validators {
                scope: Some((repo, table)),
            } => {
                let receipt = sdk
                    .list_validators(db, &repo, &table)
                    .await
                    .map_err(request_error)?;
                let validators: Vec<Value> = receipt
                    .validators
                    .iter()
                    .map(|binding| {
                        json!({
                            "validator_id": output::sanitize(&binding.validator_id),
                            "priority": binding.priority.to_string(),
                        })
                    })
                    .collect();
                Ok(json!({
                    "table": output::sanitize(&receipt.table),
                    "validators": validators,
                }))
            }
            Self::Validators { scope: None } => {
                let entries = sdk.list_all_validators(db).await.map_err(request_error)?;
                let validators: Vec<Value> = entries
                    .iter()
                    .map(|entry| {
                        json!({
                            "id": output::sanitize(&entry.id),
                            "name": output::sanitize(&entry.name),
                            "kind": output::sanitize(&entry.kind),
                            "bound_in": entry
                                .bound_in
                                .iter()
                                .map(|table| output::sanitize(table))
                                .collect::<Vec<_>>(),
                        })
                    })
                    .collect();
                Ok(json!({ "validators": validators }))
            }
        }
    }
}

async fn export(
    client: &SessionClient,
    db: &str,
    name: String,
    out: Option<String>,
    source_out: Option<String>,
) -> Result<Value, ShellError> {
    let result = send(client, db, ddl::export_function(name.clone())).await?;
    let [DVal::String(wasm), source, DVal::String(hash)] = echo(&result)? else {
        return Err(ShellError::Server);
    };
    let source = match source {
        DVal::String(text) => Some(text),
        DVal::Null => None,
        _ => return Err(ShellError::Server),
    };
    let module = STANDARD.decode(wasm).map_err(|_| ShellError::Server)?;
    let mut fields = Map::new();
    fields.insert("name".into(), output::sanitize(&name).into());
    fields.insert("hash".into(), output::sanitize(hash).into());
    fields.insert("size".into(), module.len().to_string().into());
    match &out {
        Some(path) => {
            write_new(path, &module)?;
            fields.insert("out".into(), output::sanitize(path).into());
        }
        None => {
            fields.insert("wasm_base64".into(), output::sanitize(wasm).into());
        }
    }
    match (&source_out, source) {
        (Some(path), Some(text)) => {
            write_new(path, text.as_bytes())?;
            fields.insert("source_out".into(), output::sanitize(path).into());
        }
        (_, source) => {
            fields.insert(
                "source".into(),
                source.map_or(Value::Null, |text| output::sanitize(text).into()),
            );
        }
    }
    Ok(Value::Object(fields))
}

fn description(receipt: DescribeFunctionReceipt) -> Value {
    let tier = receipt.tier.flatten().map(|tier| {
        json!({
            "tier": match tier.tier {
                FunctionTierKind::Fast => "fast",
                FunctionTierKind::Optimized => "optimized",
            },
            "mode": mode_name(tier.mode),
            "calls_observed": tier.calls_observed.to_string(),
            "upgrade_state": match tier.upgrade_state {
                FunctionUpgradeState::Idle => "idle",
                FunctionUpgradeState::Scheduled => "scheduled",
                FunctionUpgradeState::Failed => "failed",
                FunctionUpgradeState::Done => "done",
                FunctionUpgradeState::Exhausted => "exhausted",
            },
        })
    });
    let state = match &receipt.state {
        DescribeFunctionState::Loaded => json!("loaded"),
        DescribeFunctionState::Unloadable { reason } => {
            json!({ "unloadable": output::sanitize(reason) })
        }
        DescribeFunctionState::Corrupt { expected, actual } => json!({
            "corrupt": {
                "expected": output::sanitize(expected),
                "actual": output::sanitize(actual),
            },
        }),
    };
    json!({
        "name": output::sanitize(&receipt.name),
        "lang": output::sanitize(&receipt.lang),
        "lang_version": receipt.lang_version.flatten().map(|v| v.to_string()),
        "origin": receipt.origin.flatten().map(|text| output::sanitize(&text)),
        "abi": receipt.abi.flatten().map(|abi| abi.to_string()),
        "hash": receipt.hash.flatten().map(|text| output::sanitize(&text)),
        "size": receipt.size.flatten().map(|size| size.to_string()),
        "optimize": mode_name(receipt.optimize),
        "tier": tier,
        "state": state,
    })
}

fn mode_name(mode: FunctionTierMode) -> &'static str {
    match mode {
        FunctionTierMode::Auto => "auto",
        FunctionTierMode::Now => "now",
        FunctionTierMode::Never => "never",
    }
}
