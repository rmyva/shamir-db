//! What the reply to a request is named by: a port of `request-plan.ts`. A
//! reply carries slots and field ids only, so the request keeps the names.

use super::operation::operation_name;
use super::Body;
use crate::json::{Json, Members, Place};
use crate::lower::read::ReadShape;
use crate::reply::{BodyPlan, Labels, OpKind, OpPlan, RootPlan};
use crate::request::{repository_of, MAIN};
use crate::tables::{EnumDef, Tables};
use crate::NamedError;

/// The plan of a request that passed the walk.
pub(crate) fn reply_root(root: &Json, tables: &'static Tables) -> Result<RootPlan, NamedError> {
    let at = &Place::ROOT;
    Ok(match root.get("op").and_then(Json::as_str) {
        Some("execute" | "tx_execute") => {
            match (root.get("batch"), tables.enumeration("BatchOp")) {
                (Some(batch), Some(operations)) => RootPlan::Batch {
                    id: batch.get("id").and_then(Json::as_str).map(str::to_owned),
                    body: body(batch, operations, &at.key("batch")?)?,
                },
                _ => RootPlan::Plain,
            }
        }
        Some("create_cursor") => match root.get("query").and_then(Json::members) {
            Some(query) => RootPlan::Rows(read("", query, &at.key("query")?)?),
            None => RootPlan::Plain,
        },
        Some("get_record") => {
            let repo = root.get("repo").and_then(Json::as_str);
            RootPlan::Rows(OpPlan {
                alias: String::new(),
                repo: repo.unwrap_or(MAIN).to_owned(),
                op: "from",
                kind: OpKind::Read(None),
            })
        }
        Some("fetch_next") => RootPlan::Page,
        _ => RootPlan::Plain,
    })
}

/// The operations of one body, by their slots.
fn body(body: &Json, operations: &'static EnumDef, at: &Place<'_>) -> Result<BodyPlan, NamedError> {
    let mut plan = BodyPlan::default();
    if let Some(queries) = body.get("queries").and_then(Json::members) {
        let at = &at.key("queries")?;
        for (alias, entry) in Body::of(queries, at)?.operations() {
            plan.ops
                .push(operation(alias, entry, operations, &at.key(alias)?)?);
        }
    }
    Ok(plan)
}

fn operation(
    alias: &str,
    entry: &Json,
    operations: &'static EnumDef,
    at: &Place<'_>,
) -> Result<OpPlan, NamedError> {
    let members = entry.members().unwrap_or(Members::EMPTY);
    let op = operation_name(operations, members, at)?;
    let nested = |kind: fn(BodyPlan) -> OpKind| match entry.get(op) {
        Some(nested) => Ok(kind(body(nested, operations, &at.key(op)?)?)),
        None => Err(at.refuse("the entry has no body")),
    };
    let kind = match op {
        "from" => return read(alias, members, at),
        "batch" => nested(OpKind::Batch)?,
        "for_each" => nested(OpKind::Loop)?,
        "subscribe" | "unsubscribe" => OpKind::Subscription,
        _ => {
            let list = members.get("list").and_then(Json::as_str);
            let (reply_key, subject) = match list.filter(|_| op == "list") {
                Some("databases") => ("list_databases", None),
                Some("repos") => ("list_repos", None),
                Some("tables") => ("list_tables", None),
                Some(_) => (op, members.get("table")),
                None => (op, members.get(op)),
            };
            let names = members.get("names").and_then(Json::as_array);
            let names = names.into_iter().flatten().filter_map(Json::as_str);
            OpKind::Other {
                reply_key,
                subject: subject.and_then(Json::as_str).map(str::to_owned),
                names: names.map(str::to_owned).collect(),
            }
        }
    };
    Ok(OpPlan {
        alias: alias.to_owned(),
        repo: repository_of(members).unwrap_or(MAIN).to_owned(),
        op,
        kind,
    })
}

fn read(alias: &str, query: Members<'_>, at: &Place<'_>) -> Result<OpPlan, NamedError> {
    Ok(OpPlan {
        alias: alias.to_owned(),
        repo: repository_of(query).unwrap_or(MAIN).to_owned(),
        op: "from",
        kind: OpKind::Read(ReadShape::reply_columns(query, at)?.map(Labels::new)),
    })
}
