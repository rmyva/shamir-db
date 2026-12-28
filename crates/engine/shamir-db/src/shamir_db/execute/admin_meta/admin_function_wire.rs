//! Admin handlers: DescribeFunction, ExportFunction, CheckFunction, AlterFunction.

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use shamir_types::core::own_frame::on_heap;

use crate::query::batch::{BatchError, BatchOp};
use crate::query::read::QueryResult;
use crate::shamir_db::FunctionSource;
use crate::shamir_db::FunctionState;
use crate::types::value::QueryValue;
use crate::DbError;
use shamir_engine::function::{Tier, TierMode, UpgradeState};
use shamir_query_types::read::receipts::{
    DescribeFunctionReceipt, DescribeFunctionState, DescribeFunctionTier, FunctionTierKind,
    FunctionTierMode as WireTierMode, FunctionUpgradeState, FunctionValidatorReceiptDto,
    TypedReplyDto,
};
use shamir_types::mpack;

use super::admin_dispatch::ShamirAdminExecutor;
use super::helpers::{admin_result, admin_typed_result};

/// Facade authorization failures arrive as `DbError::Function("access denied: ...")`;
/// give them the structured `access_denied` code like the other admin handlers.
fn facade_err(e: DbError) -> BatchError {
    let code = match &e {
        DbError::Function(m) if m.starts_with("access denied:") => {
            Some("access_denied".to_string())
        }
        _ => None,
    };
    let message = match (&code, e) {
        (Some(_), DbError::Function(m)) => m,
        (_, e) => e.to_string(),
    };
    BatchError::QueryError {
        alias: String::new(),
        message,
        code,
    }
}

/// Stable wire name of a tier mode.
fn optimize_name(mode: TierMode) -> &'static str {
    match mode {
        TierMode::Auto => "auto",
        TierMode::Now => "now",
        TierMode::Never => "never",
    }
}

/// Inverse of [`optimize_name`]; `None` for an unknown string.
pub(super) fn parse_optimize(s: &str) -> Option<TierMode> {
    match s {
        "auto" => Some(TierMode::Auto),
        "now" => Some(TierMode::Now),
        "never" => Some(TierMode::Never),
        _ => None,
    }
}

fn tier_name(tier: Tier) -> FunctionTierKind {
    match tier {
        Tier::Fast => FunctionTierKind::Fast,
        Tier::Optimized => FunctionTierKind::Optimized,
    }
}

fn wire_tier_mode(mode: TierMode) -> WireTierMode {
    match mode {
        TierMode::Auto => WireTierMode::Auto,
        TierMode::Now => WireTierMode::Now,
        TierMode::Never => WireTierMode::Never,
    }
}

fn upgrade_state_name(state: UpgradeState) -> FunctionUpgradeState {
    match state {
        UpgradeState::Idle => FunctionUpgradeState::Idle,
        UpgradeState::Scheduled => FunctionUpgradeState::Scheduled,
        UpgradeState::Failed => FunctionUpgradeState::Failed,
        UpgradeState::Done => FunctionUpgradeState::Done,
        UpgradeState::Exhausted => FunctionUpgradeState::Exhausted,
    }
}

/// `lang` validation shared by create/check (PROC-0 D6 rule 1) and by the
/// validator registration wire (same rule: the explicit `lang` must name the
/// supplied payload field). `payload` is `Some("wasm")`,
/// `Some("source")` or `None`; callers only invoke this against a supplied
/// field, so `None` only matters for the `source` rule below. `lang = "shamir"`
/// names the source field. Rust sources are no longer built by the server:
/// `lang = "rust"` is refused with build-and-upload-wasm guidance, and a
/// `source` payload without an explicit `lang` is refused as well.
pub(in crate::shamir_db::execute) fn validate_lang(
    lang: Option<&str>,
    payload: Option<&str>,
) -> Result<(), String> {
    match lang {
        None if payload == Some("source") => Err(
            "lang is required for source; accepted value: \"shamir\"".to_string(),
        ),
        Some("rust") if payload == Some("source") => Err(
            "the server does not build Rust; build the module (`cargo build --target wasm32-unknown-unknown --release`) and upload it as wasm"
                .to_string(),
        ),
        Some("shamir") if payload == Some("wasm") => Err(
            "lang \"shamir\" requires the \"source\" field, but \"wasm\" was supplied".to_string(),
        ),
        Some("wasm") if payload == Some("source") => Err(
            "lang \"wasm\" requires the \"wasm\" field, but \"source\" was supplied".to_string(),
        ),
        Some("rust") if payload == Some("wasm") => Err(
            "lang \"rust\" requires the \"source\" field, but \"wasm\" was supplied".to_string(),
        ),
        Some(v) if v != "wasm" && v != "rust" && v != "shamir" => Err(format!(
            "unknown lang \"{v}\" (must be \"wasm\", \"rust\" or \"shamir\")"
        )),
        _ => Ok(()),
    }
}

fn opt_str(v: Option<String>) -> QueryValue {
    match v {
        Some(s) => QueryValue::Str(s),
        None => QueryValue::Null,
    }
}

impl ShamirAdminExecutor {
    pub(super) async fn handle_describe_function(
        &self,
        batch_op: &BatchOp,
    ) -> Result<QueryResult, BatchError> {
        let BatchOp::DescribeFunction(op) = batch_op else {
            unreachable!("handle_describe_function called with non-DescribeFunction op");
        };

        let d = self
            .shamir
            .describe_function_as(&op.describe_function, self.actor.clone())
            .await
            .map_err(facade_err)?;

        let tier = d.tier_report.as_ref().map(|t| DescribeFunctionTier {
            tier: tier_name(t.tier),
            mode: wire_tier_mode(t.mode),
            calls_observed: t.calls_observed,
            upgrade_state: upgrade_state_name(t.upgrade_state),
        });
        let state = match &d.state {
            FunctionState::Loaded => DescribeFunctionState::Loaded,
            FunctionState::Unloadable { reason } => DescribeFunctionState::Unloadable {
                reason: reason.clone(),
            },
            FunctionState::Corrupt { expected, actual } => DescribeFunctionState::Corrupt {
                expected: expected.clone(),
                actual: actual.clone(),
            },
        };
        Ok(admin_typed_result(TypedReplyDto::FunctionValidatorReceipt(
            FunctionValidatorReceiptDto::DescribeFunction(DescribeFunctionReceipt {
                name: d.name.clone(),
                lang: d.lang.clone(),
                lang_version: d.lang_version.map(Some),
                origin: d.origin_claim.clone().map(Some),
                abi: d.abi_version.map(Some),
                hash: d.hash.clone().map(Some),
                size: d.byte_size.map(|v| Some(v as u64)),
                optimize: wire_tier_mode(d.optimize),
                tier: tier.map(Some),
                state,
            }),
        )))?
    }

    pub(super) async fn handle_export_function(
        &self,
        batch_op: &BatchOp,
    ) -> Result<QueryResult, BatchError> {
        let BatchOp::ExportFunction(op) = batch_op else {
            unreachable!("handle_export_function called with non-ExportFunction op");
        };

        let e = self
            .shamir
            .export_function_as(&op.export_function, self.actor.clone())
            .await
            .map_err(facade_err)?;

        Ok(admin_result(mpack!({
            "wasm": @(QueryValue::Str(STANDARD.encode(&e.bytes))),
            "source": @opt_str(e.source),
            "hash": @(QueryValue::Str(e.hash)),
        })))?
    }

    pub(super) async fn handle_check_function(
        &self,
        batch_op: &BatchOp,
    ) -> Result<QueryResult, BatchError> {
        let BatchOp::CheckFunction(op) = batch_op else {
            unreachable!("handle_check_function called with non-CheckFunction op");
        };
        let spec = &op.check_function;

        let err = |msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: None,
        };

        if spec.wasm.is_some() == spec.source.is_some() {
            return Err(err(
                "check_function requires exactly one of 'source' or 'wasm'".to_string(),
            ));
        }
        let payload = if spec.wasm.is_some() {
            "wasm"
        } else {
            "source"
        };
        validate_lang(spec.lang.as_deref(), Some(payload)).map_err(err)?;

        let optimize = match spec.optimize.as_deref() {
            Some(v) => match parse_optimize(v) {
                Some(m) => m,
                None => {
                    return Err(err(format!(
                        "unknown optimize \"{v}\" (must be \"auto\", \"now\" or \"never\")"
                    )));
                }
            },
            None => TierMode::Auto,
        };

        let report = if let Some(ref wasm_b64) = spec.wasm {
            let bytes = STANDARD
                .decode(wasm_b64)
                .map_err(|e| err(format!("invalid base64 wasm: {e}")))?;
            on_heap(|| {
                self.shamir.check_function_as(
                    self.actor.clone(),
                    FunctionSource::Wasm(&bytes),
                    optimize,
                )
            })
            .await
            .map_err(facade_err)?
        } else {
            // Lang-aware dispatch: `validate_lang` above only accepts
            // lang = "shamir" with a source payload, so this arm is the
            // only reachable source dispatch.
            let src = spec.source.as_deref().expect("source present");
            let source = match spec.lang.as_deref() {
                Some("shamir") => FunctionSource::Shamir(src),
                _ => unreachable!("validate_lang accepted a non-shamir source lang"),
            };
            on_heap(|| {
                self.shamir
                    .check_function_as(self.actor.clone(), source, optimize)
            })
            .await
            .map_err(facade_err)?
        };

        Ok(admin_result(mpack!({
            "ok": true,
            "size": @(QueryValue::Int(report.byte_size as i64)),
            "abi": @(QueryValue::Int(report.abi_version as i64)),
            "origin": @opt_str(report.origin_claim),
            "hash": @(QueryValue::Str(report.hash.to_hex())),
            "functions": @(QueryValue::Int(report.function_count as i64)),
            "imports": @(QueryValue::Int(report.import_count as i64)),
            "exports": @(QueryValue::Int(report.export_count as i64)),
        })))?
    }

    pub(super) async fn handle_alter_function(
        &self,
        batch_op: &BatchOp,
    ) -> Result<QueryResult, BatchError> {
        let BatchOp::AlterFunction(op) = batch_op else {
            unreachable!("handle_alter_function called with non-AlterFunction op");
        };

        let err = |msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: None,
        };

        let mode = match parse_optimize(&op.optimize) {
            Some(m) => m,
            None => {
                return Err(err(format!(
                    "unknown optimize \"{}\" (must be \"auto\", \"now\" or \"never\")",
                    op.optimize
                )));
            }
        };

        self.shamir
            .alter_function_optimize_as(&op.alter_function, mode, self.actor.clone())
            .await
            .map_err(facade_err)?;

        Ok(admin_result(mpack!({
            "altered_function": @(QueryValue::Str(op.alter_function.clone())),
            "optimize": @(QueryValue::Str(optimize_name(mode).to_string())),
        })))?
    }
}
