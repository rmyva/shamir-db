//! Example: a procedure that builds a query with the query builder and runs
//! it via `ctx.db().execute()` (SDK Stage B2 — builder in the guest).
//!
//! Build:
//! ```sh
//! cargo build --release --target wasm32-unknown-unknown -p fn-procedure-builder
//! ```

use std::rc::Rc;

use shamir_sdk::builder::{batch::Batch, response::BatchResponseExt, Query};
use shamir_sdk::prelude::*;
use shamir_sdk::Error;

/// Counts rows in `items` where `n >= 2`, built with the query builder and
/// executed through `ctx.db().execute()`.
#[shamir_sdk::procedure]
pub async fn count_big(ctx: Ctx, _params: Params) -> Result<Value> {
    // Field names are lowered to ids through the repo's dictionary.
    let fields = ctx.db().table("items").field_scope("main")?;
    let mut b = Batch::new();
    b.id(0);
    b.scopes([fields.scope.clone()]);
    let rows = b
        .try_query(
            "rows",
            Query::from("items")
                .with_scope(Rc::new(fields.dict.clone()))
                .where_gte("n", 2_i64),
        )
        .map_err(|e| Error::user(format!("build the query: {e}")))?;
    let resp = ctx.db().execute(&b)?;
    Ok(Value::Int(resp.get_rows(&rows).len() as i64))
}
