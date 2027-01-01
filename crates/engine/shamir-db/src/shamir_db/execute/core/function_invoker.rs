//! `FunctionInvoker` implementation for `ShamirDb`.

use crate::access::{Action, Actor, ResourcePath};
use crate::query::batch::{BatchError, CallInputs, FunctionInvoker};
use crate::query::read::QueryResult;
use shamir_query_types::batch::ExecPolicy;
use shamir_query_types::read::query_result::QueryResultValue;

use super::super::shamir_db::ShamirDb;
use super::helpers::query_value_to_dval;
use super::scope_pin::PinnedRepos;

tokio::task_local! {
    /// Policy of the request whose `Call` is running: the function's own
    /// database requests are held to it.
    pub(in crate::shamir_db) static CALLER_POLICY: ExecPolicy;
}

/// FunctionInvoker that invokes functions via `ShamirDb::invoke_function_in_db_as`.
pub(super) struct ShamirFunctionInvoker {
    pub(super) shamir: ShamirDb,
    pub(super) db_name: String,
    /// Field ids of the params and the reply belong to these dictionaries.
    pub(super) pinned: PinnedRepos,
    pub(super) policy: ExecPolicy,
}

#[async_trait::async_trait]
impl FunctionInvoker for ShamirFunctionInvoker {
    async fn invoke_call(
        &self,
        op: &crate::query::CallOp,
        actor: &Actor,
        inputs: &CallInputs<'_>,
    ) -> Result<QueryResult, BatchError> {
        // Layout:
        //   - Each param at index i is stored under key "i" (positional access).
        //   - The full array is stored under key "args" as QueryValue::List.
        //
        // Guest SDK reads: `params.get("0")` for first arg, or
        // `params.get("args")` for the whole array.
        // Load the producing repo's dictionary WITHOUT minting: the map-form
        // conversions below name field ids / resolve spellings against the
        // repo's published dictionary only.
        let db = self
            .shamir
            .get_db(&self.db_name)
            .ok_or_else(|| BatchError::QueryError {
                alias: String::new(),
                message: format!("Database '{}' not found", self.db_name),
                code: None,
            })?;
        // A repository closed to the caller answers as an absent one.
        let store = ResourcePath::store(self.db_name.clone(), op.repo.clone());
        let open = self
            .shamir
            .authorize_access(actor, &store, Action::Execute)
            .await
            .is_ok();
        let repo_instance = self
            .pinned
            .resolve(&db, &op.repo)
            .filter(|_| open)
            .ok_or_else(|| BatchError::QueryError {
                alias: String::new(),
                message: format!("Repository '{}/{}' not found", self.db_name, op.repo),
                code: None,
            })?;
        let interner_mgr =
            repo_instance
                .repo_interner()
                .await
                .map_err(|e| BatchError::QueryError {
                    alias: String::new(),
                    message: e.to_string(),
                    code: None,
                })?;
        let interner = interner_mgr
            .get()
            .await
            .map_err(|e| BatchError::QueryError {
                alias: String::new(),
                message: e.to_string(),
                code: None,
            })?;
        // Every parameter resolves before the function runs.
        let args_list = inputs.resolve(&op.params, interner)?;
        let mut params = crate::engine::function::Params::new();
        for (i, qv) in args_list.iter().enumerate() {
            params.set(i.to_string(), qv.clone());
        }
        params.set("args", crate::types::value::QueryValue::List(args_list));

        // The code is read from the failure that actually escapes; nothing is
        // stored outside it, so an earlier refused gateway call cannot supply
        // a code to a later unrelated failure.
        let invocation = self.shamir.invoke_function_in_db_as_with_gateway_code(
            &self.db_name,
            &op.repo,
            &op.call,
            params,
            actor.clone(),
        );
        let qv = CALLER_POLICY
            .scope(self.policy.clone(), invocation)
            .await
            .map_err(|failure| BatchError::QueryError {
                alias: String::new(),
                message: failure.to_string(),
                code: function_refusal_code(failure.code()),
            })?;

        // Map QueryValue -> QueryResult with `value` field. The conversion
        // is total for every scalar shape; a refused shape (unregistered map
        // key / set / decimal, or an out-of-range Big) escapes as a batch
        // error.
        let dval = query_value_to_dval(&qv, &|name: &str| interner.get_ind(name).map(|k| k.id()))?;
        Ok(QueryResult::with_value(QueryResultValue::Call(dval)))
    }
}

/// A stored function can send a DB request of its own and surface that
/// request's dictionary fence through the outer call. The wire code alone
/// cannot distinguish it from the outer batch's pre-execution fence, so map
/// only this inner code to the generic function refusal. Never inspect error
/// text: messages are diagnostics and may be caller-derived.
pub(super) fn function_refusal_code(code: Option<&str>) -> Option<String> {
    code.map(|code| {
        if code == "dictionary_mismatch" {
            "invalid_request".to_owned()
        } else {
            code.to_owned()
        }
    })
}
