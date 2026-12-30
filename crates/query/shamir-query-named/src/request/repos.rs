//! The repositories of a request and whether it only reads, from its JSON: a
//! port of `collectReposDeep` (`dictionary-execute.ts`), `readsOnly` and
//! `fencedRepo` (`numeric/session.ts`).

use shamir_collections::TSet;

use crate::json::{Json, Members, Place};
use crate::NamedError;

/// The repository of a table reference: the first of `[repo, table]`, else
/// `main`.
pub(crate) fn repo_of_table(table: &Json) -> &str {
    match table {
        Json::Array(pair) => pair.first().and_then(Json::as_str).unwrap_or(MAIN),
        _ => MAIN,
    }
}

/// The repository an operation addresses: its table reference, else its
/// member `repo`.
pub(crate) fn repository_of(members: Members<'_>) -> Option<&str> {
    TABLE_MEMBERS
        .iter()
        .find_map(|name| members.get(name))
        .map(repo_of_table)
        .or_else(|| members.get("repo").and_then(Json::as_str))
}

pub(crate) const MAIN: &str = "main";

/// Members that hold the table of a data operation, in the order of
/// `repositoryOfOpMembers` (`lower-batch.ts`).
const TABLE_MEMBERS: [&str; 5] = ["insert_into", "update", "delete_from", "from", "set"];

/// Operations whose repository is `main` when they do not name one and whose
/// dictionary has to be declared: their field ids are sent, or come back in the
/// reply (`keyed_reply_repos` in `ops/batch/ops/scope/repos.rs`).
const DEFAULTED: [&str; 9] = [
    "call",
    "create_index",
    "create_table",
    "set_table_schema",
    "add_schema_rule",
    "remove_schema_rule",
    "get_table_schema",
    "describe_table",
    "changes_since",
];

/// The repositories a request declares, in the order of its scope table.
pub(super) fn scope_repos(root: &Json) -> Result<Vec<String>, NamedError> {
    let mut repos = TSet::default();
    match root.get("op").and_then(Json::as_str) {
        Some("execute" | "tx_execute") => {
            if let Some(queries) = root.get("batch").and_then(|batch| batch.get("queries")) {
                collect(queries, &mut repos, &Place::ROOT)?;
            }
        }
        Some("create_cursor") => {
            let query = root.get("query").and_then(Json::members);
            repos.insert(query.and_then(repository_of).unwrap_or(MAIN));
        }
        Some("get_record") => {
            repos.extend(root.get("repo").and_then(Json::as_str));
        }
        _ => {}
    }
    Ok(repos.into_iter().map(str::to_owned).collect())
}

fn collect<'j>(
    queries: &'j Json,
    repos: &mut TSet<&'j str>,
    at: &Place<'_>,
) -> Result<(), NamedError> {
    for (alias, entry) in queries.members().into_iter().flat_map(Members::iter) {
        let sources = entry.get("subscribe").and_then(Json::as_array);
        for table in sources.into_iter().flatten().filter_map(|s| s.get("table")) {
            repos.insert(repo_of_table(table));
        }
        let deliver = entry.get("deliver");
        if let Some(call) = deliver
            .and_then(|deliver| deliver.get("call"))
            .and_then(Json::members)
        {
            repos.insert(repository_of(call).unwrap_or(MAIN));
        }
        if let Some(members) = entry.members() {
            repos.extend(addressed(members));
        }
        let delivered = deliver
            .and_then(|deliver| deliver.get("batch"))
            .and_then(|sub_batch| sub_batch.get("batch"));
        let nested = entry
            .get("batch")
            .or_else(|| entry.get("for_each"))
            .or(delivered)
            .and_then(|body| body.get("queries"));
        if let Some(queries) = nested {
            collect(queries, repos, &at.key(alias)?)?;
        }
    }
    Ok(())
}

/// `extractRepoOf`: the repository an entry names or implies.
fn addressed(members: Members<'_>) -> Option<&str> {
    repository_of(members).or_else(|| {
        DEFAULTED
            .iter()
            .any(|op| members.get(op).is_some())
            .then_some(MAIN)
    })
}

/// Whether a request writes nothing at any depth. Only then may a name nobody
/// has written stay unknown; a subscription has its own rule.
pub(super) fn reads_only(root: &Json) -> Result<bool, NamedError> {
    match root.get("batch").and_then(|batch| batch.get("queries")) {
        Some(queries) => all_read(queries, &Place::ROOT),
        None => Ok(true),
    }
}

fn all_read(queries: &Json, at: &Place<'_>) -> Result<bool, NamedError> {
    for (alias, entry) in queries.members().into_iter().flat_map(Members::iter) {
        let nested = entry.get("batch").or_else(|| entry.get("for_each"));
        let reads = match nested {
            Some(body) => match body.get("queries") {
                Some(queries) => all_read(queries, &at.key(alias)?)?,
                None => true,
            },
            None => entry.get("from").is_some() || entry.get("subscribe").is_some(),
        };
        if !reads {
            return Ok(false);
        }
    }
    Ok(true)
}
