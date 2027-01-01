//! What the reply to a request is named by: a port of `request-plan.ts`. A
//! reply carries slots and field ids only, so the request keeps the names.

use shamir_query_types::batch::refusal::{Deed, Effects};

use super::operation::operation_name;
use super::Body;
use crate::json::{Json, Members, Place};
use crate::lower::engine::unsigned;
use crate::lower::read::ReadShape;
use crate::reply::{
    effects_of_batch, BodyPlan, CallerId, Labels, OpKind, OpPlan, RequestPlan, RootPlan,
};
use crate::request::{repository_of, MAIN};
use crate::tables::{EnumDef, Tables};
use crate::NamedError;

/// The plan of a request that passed the walk.
pub(crate) fn request_plan(
    root: &Json,
    tables: &'static Tables,
) -> Result<RequestPlan, NamedError> {
    let at = &Place::ROOT;
    let op = root.get("op").and_then(Json::as_str);
    let requests = tables.enumeration("DbRequest");
    let op = requests.zip(op).and_then(|(def, op)| def.variant(op));
    let op = op.map_or("", |variant| variant.name);
    let mut effects = Effects::of_request(op);
    let plan = match op {
        "execute" | "tx_execute" => {
            let mut plan = BodyPlan::default();
            let batch = root.get("batch");
            if let (Some(batch), Some(operations)) = (batch, tables.enumeration("BatchOp")) {
                plan = body(batch, operations, &at.key("batch")?)?;
            }
            effects = effects_of_batch(&plan, op == "tx_execute");
            let id = batch.and_then(|batch| batch.get("id"));
            RootPlan::Batch {
                id: caller_id(id, &at.key("id")?)?,
                body: plan,
            }
        }
        "create_cursor" => match root.get("query").and_then(Json::members) {
            Some(query) => RootPlan::Rows(read("", query, &at.key("query")?)?),
            None => RootPlan::Plain,
        },
        "get_record" => {
            let repo = root.get("repo").and_then(Json::as_str);
            RootPlan::Rows(OpPlan {
                alias: String::new(),
                repo: repo.unwrap_or(MAIN).to_owned(),
                op: "from",
                deed: Deed::Reads,
                kind: OpKind::Read(None),
            })
        }
        "fetch_next" => RootPlan::Page,
        _ => RootPlan::Plain,
    };
    Ok(RequestPlan {
        root: plan,
        effects,
        db: root.get("db").and_then(Json::as_str).map(str::to_owned),
    })
}

/// The id of a batch; without one it is refused before this.
fn caller_id(id: Option<&Json>, at: &Place<'_>) -> Result<CallerId, NamedError> {
    Ok(match id {
        Some(Json::Str(text)) => CallerId::Text(text.clone()),
        Some(number) => CallerId::Number(unsigned(number, u64::MAX, at)?),
        None => CallerId::Number(0),
    })
}

/// The operations of one body, by their slots.
fn body(body: &Json, operations: &'static EnumDef, at: &Place<'_>) -> Result<BodyPlan, NamedError> {
    let mut plan = BodyPlan {
        transactional: body.get("transactional") == Some(&Json::Bool(true)),
        ..BodyPlan::default()
    };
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
        deed: Deed::of(op, members.get("operation").and_then(Json::as_str)),
        kind,
    })
}

fn read(alias: &str, query: Members<'_>, at: &Place<'_>) -> Result<OpPlan, NamedError> {
    Ok(OpPlan {
        alias: alias.to_owned(),
        repo: repository_of(query).unwrap_or(MAIN).to_owned(),
        op: "from",
        deed: Deed::Reads,
        kind: OpKind::Read(ReadShape::reply_columns(query, at)?.map(Labels::new)),
    })
}
