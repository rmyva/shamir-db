//! `access-tree` CLI command — render the Shomer access-control tree.
//!
//! Two modes, one binary:
//!
//! * **offline** (default) — open `data_dir` directly via [`ShamirDb::init`]
//!   and assemble the tree as the `System` actor. Works when the server is
//!   stopped; requires exclusive access to the redb files (single-writer),
//!   so the server must not be running.
//! * **online** (`--connect host:port`) — authenticate to a running server
//!   over TLS+SCRAM as an admin and request the tree via the `access_tree`
//!   DDL op. The server gates it on `Manage` of the root, so a non-admin
//!   user is denied.
//!
//! Both modes obtain the same `access_tree` [`QueryValue`] tree; output is
//! either a pretty-printed QueryValue dump (`--pretty`) or a rendered
//! ASCII tree.

use std::net::SocketAddr;
use std::time::Duration;

use anyhow::{anyhow, Context};
use zeroize::Zeroizing;

use shamir_client::{Client, ConnectOptions};
use shamir_collections::new_map;
use shamir_db::shamir_db::SystemStoreConfig;
use shamir_db::ShamirDb;
use shamir_query_types::read::receipts::{
    AccessGroup, AccessPrincipal, AccessPrincipals, AccessTreeNode, AccessTreeReceipt,
    TypedReplyDto,
};
use shamir_query_types::read::{OpSlot, QueryRecord};
use shamir_sync::format_stamp::{inspect_gate, EpochPolicy};
use shamir_types::types::value::QueryValue;

use crate::config::Config;

/// Parsed `access-tree` arguments (mirrors the clap subcommand in `main`).
#[derive(Debug, Clone, Default)]
pub struct AccessTreeArgs {
    /// Resource-depth cap: 0=root, 1=db, 2=store, 3=table. `None` = full.
    pub depth: Option<u32>,
    /// Restrict the resource tree to a single database.
    pub db: Option<String>,
    /// Emit the raw QueryValue dump instead of the rendered ASCII tree.
    pub pretty: bool,
    /// Online mode: connect to a running server at `host:port`.
    pub connect: Option<String>,
    /// SNI hostname for TLS in online mode (matches the server cert).
    pub server_name: String,
    /// Username for online mode (must be an admin).
    pub user: Option<String>,
    /// Password for online mode; falls back to `$SHAMIR_PASSWORD`.
    pub password: Option<String>,
}

/// Fetch the access tree — offline (open `data_dir`) or online
/// (`--connect`). The rendering/printing is left to the caller so this is
/// directly testable.
pub async fn fetch_tree(config: &Config, args: &AccessTreeArgs) -> anyhow::Result<QueryValue> {
    match &args.connect {
        Some(addr) => fetch_online(args, addr).await,
        None => fetch_offline(config, args).await,
    }
}

/// Run the command: fetch the tree (offline or online) and print it.
pub async fn run(config: &Config, args: &AccessTreeArgs) -> anyhow::Result<()> {
    let tree = fetch_tree(config, args).await?;

    if args.pretty {
        println!("{}", format_pretty(&tree, 0));
    } else {
        println!("{}", render(&tree));
    }
    Ok(())
}

/// Minimal pretty-printer for [`QueryValue`] trees — produces an indented
/// text representation suitable for human inspection of the access tree.
pub fn format_pretty(v: &QueryValue, indent: usize) -> String {
    let pad = "  ".repeat(indent);
    let inner_pad = "  ".repeat(indent + 1);
    match v {
        QueryValue::Null => "null".to_string(),
        QueryValue::Bool(b) => b.to_string(),
        QueryValue::Int(i) => i.to_string(),
        QueryValue::F64(f) => format!("{f}"),
        QueryValue::Dec(d) => format!("{d}"),
        QueryValue::Big(b) => format!("{b}"),
        QueryValue::Str(s) => format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"")),
        QueryValue::Bin(b) => format!("\"<bin:{}>\"", b.len()),
        QueryValue::List(items) => {
            if items.is_empty() {
                return "[]".to_string();
            }
            let mut out = String::from("[\n");
            for (i, item) in items.iter().enumerate() {
                out.push_str(&inner_pad);
                out.push_str(&format_pretty(item, indent + 1));
                if i + 1 < items.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            out.push_str(&pad);
            out.push(']');
            out
        }
        QueryValue::Set(set) => {
            let items: Vec<_> = set.iter().collect();
            if items.is_empty() {
                return "[]".to_string();
            }
            let mut out = String::from("[\n");
            for (i, item) in items.iter().enumerate() {
                out.push_str(&inner_pad);
                out.push_str(&format_pretty(item, indent + 1));
                if i + 1 < items.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            out.push_str(&pad);
            out.push(']');
            out
        }
        QueryValue::Map(map) => {
            if map.is_empty() {
                return "{}".to_string();
            }
            let mut out = String::from("{\n");
            let entries: Vec<_> = map.iter().collect();
            for (i, (k, val)) in entries.iter().enumerate() {
                out.push_str(&inner_pad);
                out.push_str(&format!(
                    "\"{}\"",
                    k.replace('\\', "\\\\").replace('"', "\\\"")
                ));
                out.push_str(": ");
                out.push_str(&format_pretty(val, indent + 1));
                if i + 1 < entries.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            out.push_str(&pad);
            out.push('}');
            out
        }
    }
}

/// Offline: open the durable system store and assemble the tree directly.
async fn fetch_offline(config: &Config, args: &AccessTreeArgs) -> anyhow::Result<QueryValue> {
    let meta_path = config.data_dir.join("shamir_db_meta.redb");

    // Format-stamp gate (design 3.3: Inspect — access-tree never stamps).
    inspect_gate(&config.data_dir, &EpochPolicy::compiled())?;

    // redb is single-writer: a fresh open fails while the file lock is still
    // held. In normal use the server is stopped (separate process exited) and
    // the lock is free; but the OS can lag releasing a just-dropped handle
    // (e.g. right after a same-host stop), so retry briefly before giving up.
    // A genuinely-running server holds the lock past this window → we surface
    // the clear "is the server stopped?" error.
    let shamir = {
        let mut last_err = None;
        let mut opened = None;
        for _ in 0..20 {
            match ShamirDb::init(SystemStoreConfig::Fjall(meta_path.clone())).await {
                Ok(db) => {
                    opened = Some(db);
                    break;
                }
                Err(e) => {
                    last_err = Some(e);
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
            }
        }
        match opened {
            Some(db) => db,
            None => {
                return Err(anyhow!(
                    "open data_dir (is the server stopped?): {}",
                    last_err.expect("at least one attempt failed")
                ))
            }
        }
    };

    shamir
        .access_tree(args.depth, args.db.as_deref())
        .await
        .map_err(|e| anyhow!("assemble access tree: {e}"))
}

/// Online: SCRAM-authenticate to a running server and request the tree.
async fn fetch_online(args: &AccessTreeArgs, addr: &str) -> anyhow::Result<QueryValue> {
    let user = args
        .user
        .as_deref()
        .ok_or_else(|| anyhow!("--user is required with --connect"))?;
    let password = args
        .password
        .clone()
        .or_else(|| std::env::var("SHAMIR_PASSWORD").ok())
        .ok_or_else(|| anyhow!("--password or $SHAMIR_PASSWORD is required with --connect"))?;
    let sockaddr: SocketAddr = addr
        .parse()
        .with_context(|| format!("invalid --connect address '{addr}'"))?;

    let client = Client::connect(ConnectOptions {
        addr: sockaddr,
        server_name: args.server_name.clone(),
        username: user.to_string(),
        password: Zeroizing::new(password.into_bytes()),
        accept_new_host: true,
        trusted_pin: None,
        // Interactive admin CLI — keep the prior unbounded-wait behaviour.
        connect_timeout: None,
        handshake_timeout: None,
        request_timeout: None,
    })
    .await
    .map_err(|e| anyhow!("connect/authenticate: {e}"))?;

    let mut ddl = shamir_query_builder::ddl::access_tree();
    if let Some(d) = args.depth {
        ddl = ddl.depth(d);
    }
    if let Some(db) = &args.db {
        ddl = ddl.db(db);
    }
    let mut batch = shamir_query_builder::batch::Batch::new();
    batch.id(1).access_tree("tree", ddl);
    let batch = batch
        .try_build()
        .map_err(|e| anyhow!("build access_tree batch: {e}"))?;

    let resp = client.execute("default", batch).await;
    // One-shot command: a session left behind counts against the account's cap.
    let _ = tokio::time::timeout(Duration::from_secs(5), client.logout(false)).await;
    let resp = resp.map_err(|e| anyhow!("execute access_tree: {e}"))?;

    let qr = resp
        .results
        .get(&OpSlot(0))
        .ok_or_else(|| anyhow!("server returned no 'tree' result"))?;
    let rec = qr
        .records
        .first()
        .ok_or_else(|| anyhow!("empty access_tree result"))?;
    let QueryRecord::TypedReply(reply) = rec else {
        return Err(anyhow!(
            "access_tree reply is not the typed access tree receipt"
        ));
    };
    let TypedReplyDto::AccessTree(receipt) = &**reply else {
        return Err(anyhow!(
            "access_tree reply is not the typed access tree receipt"
        ));
    };
    Ok(access_tree_value(receipt))
}

/// Convert a typed [`AccessTreeReceipt`] to the plain tree map shape the
/// rendering consumes (`resources`, `functions`, `principals`).
fn access_tree_value(receipt: &AccessTreeReceipt) -> QueryValue {
    let mut fields = new_map();
    fields.insert(String::from("resources"), node_value(&receipt.resources));
    fields.insert(
        String::from("functions"),
        QueryValue::List(receipt.functions.iter().map(node_value).collect::<Vec<_>>()),
    );
    fields.insert(
        String::from("principals"),
        principals_value(&receipt.principals),
    );
    QueryValue::Map(fields)
}

/// Convert one typed tree node to the plain node map shape (including the
/// `children` list and, on function nodes, the `builtin` flag; absent
/// optional members stay absent).
fn node_value(node: &AccessTreeNode) -> QueryValue {
    let mut fields = new_map();
    fields.insert(String::from("name"), QueryValue::Str(node.name.clone()));
    fields.insert(String::from("kind"), QueryValue::Str(node.kind.clone()));
    fields.insert(String::from("owner"), QueryValue::Int(node.owner as i64));
    let owner_name = match &node.owner_name {
        Some(Some(name)) => QueryValue::Str(name.clone()),
        _ => QueryValue::Null,
    };
    fields.insert(String::from("owner_name"), owner_name);
    let group = match node.group {
        Some(Some(group)) => QueryValue::Int(group as i64),
        _ => QueryValue::Null,
    };
    fields.insert(String::from("group"), group);
    let group_name = match &node.group_name {
        Some(Some(name)) => QueryValue::Str(name.clone()),
        _ => QueryValue::Null,
    };
    fields.insert(String::from("group_name"), group_name);
    fields.insert(String::from("mode"), QueryValue::Int(i64::from(node.mode)));
    fields.insert(String::from("setuid"), QueryValue::Bool(node.setuid));
    if let Some(children) = &node.children {
        let value = match children {
            Some(children) => QueryValue::List(children.iter().map(node_value).collect::<Vec<_>>()),
            None => QueryValue::Null,
        };
        fields.insert(String::from("children"), value);
    }
    if let Some(builtin) = &node.builtin {
        let value = match builtin {
            Some(builtin) => QueryValue::Bool(*builtin),
            None => QueryValue::Null,
        };
        fields.insert(String::from("builtin"), value);
    }
    QueryValue::Map(fields)
}

/// Convert the typed principals section to the plain map shape.
fn principals_value(principals: &AccessPrincipals) -> QueryValue {
    let mut fields = new_map();
    fields.insert(
        String::from("users"),
        QueryValue::List(
            principals
                .users
                .iter()
                .map(principal_value)
                .collect::<Vec<_>>(),
        ),
    );
    fields.insert(
        String::from("groups"),
        QueryValue::List(
            principals
                .groups
                .iter()
                .map(group_value)
                .collect::<Vec<_>>(),
        ),
    );
    QueryValue::Map(fields)
}

/// Convert one typed principal to the plain `{id, name}` map shape.
fn principal_value(principal: &AccessPrincipal) -> QueryValue {
    let mut fields = new_map();
    fields.insert(String::from("id"), QueryValue::Int(principal.id as i64));
    fields.insert(
        String::from("name"),
        QueryValue::Str(principal.name.clone()),
    );
    QueryValue::Map(fields)
}

/// Convert one typed group (with its members) to the plain map shape; an
/// unresolved member name stays `Null`.
fn group_value(group: &AccessGroup) -> QueryValue {
    let mut fields = new_map();
    fields.insert(String::from("id"), QueryValue::Int(group.id as i64));
    fields.insert(String::from("name"), QueryValue::Str(group.name.clone()));
    let members = group
        .members
        .iter()
        .map(|member| {
            let mut member_fields = new_map();
            member_fields.insert(String::from("id"), QueryValue::Int(member.id as i64));
            let name = if member.name.is_empty() {
                QueryValue::Null
            } else {
                QueryValue::Str(member.name.clone())
            };
            member_fields.insert(String::from("name"), name);
            QueryValue::Map(member_fields)
        })
        .collect::<Vec<_>>();
    fields.insert(String::from("members"), QueryValue::List(members));
    QueryValue::Map(fields)
}

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

/// Render the access-tree as a human-readable ASCII tree.
pub fn render(tree: &QueryValue) -> String {
    let mut out = String::new();

    // ── resources ──
    let mut rows: Vec<(String, String, String)> = Vec::new();
    if let Some(root) = tree.get("resources") {
        collect_rows(root, "", true, true, &mut rows);
    }
    push_aligned(&mut out, &rows);

    // ── functions ──
    if let Some(fns) = tree.get("functions").and_then(|v| v.as_array()) {
        if !fns.is_empty() {
            out.push_str("\nfunctions\n");
            let mut frows: Vec<(String, String, String)> = Vec::new();
            for (i, f) in fns.iter().enumerate() {
                let last = i + 1 == fns.len();
                let connector = if last { "└─ " } else { "├─ " };
                let mut label = format!("{connector}{}", f["name"].as_str().unwrap_or("?"));
                if f["builtin"].as_bool().unwrap_or(false) {
                    label.push_str(" (builtin)");
                } else if f["setuid"].as_bool().unwrap_or(false) {
                    label.push_str(" (setuid)");
                }
                frows.push((label, owner_group(f), mode_str(mode_of(f))));
            }
            push_aligned(&mut out, &frows);
        }
    }

    // ── principals ──
    if let Some(p) = tree.get("principals") {
        out.push_str("\nprincipals\n");
        let users = p["users"].as_array().cloned().unwrap_or_default();
        let user_strs: Vec<String> = users
            .iter()
            .map(|u| {
                format!(
                    "{}({})",
                    u["name"].as_str().unwrap_or("?"),
                    u["id"].as_u64().unwrap_or(0)
                )
            })
            .collect();
        out.push_str(&format!("├─ users:  {}\n", user_strs.join(" ")));

        let groups = p["groups"].as_array().cloned().unwrap_or_default();
        let group_strs: Vec<String> = groups
            .iter()
            .map(|g| {
                let members: Vec<String> = g["members"]
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .map(|m| m["name"].as_str().unwrap_or("?").to_string())
                            .collect()
                    })
                    .unwrap_or_default();
                format!(
                    "{}({})=[{}]",
                    g["name"].as_str().unwrap_or("?"),
                    g["id"].as_u64().unwrap_or(0),
                    members.join(",")
                )
            })
            .collect();
        out.push_str(&format!("└─ groups: {}\n", group_strs.join(" ")));
    }

    out
}

/// Walk a resource node, appending `(tree_line, owner:group, mode)` rows.
fn collect_rows(
    node: &QueryValue,
    prefix: &str,
    is_last: bool,
    is_root: bool,
    out: &mut Vec<(String, String, String)>,
) {
    let connector = if is_root {
        ""
    } else if is_last {
        "└─ "
    } else {
        "├─ "
    };
    let line = format!("{prefix}{connector}{}", node_label(node));
    out.push((line, owner_group(node), mode_str(mode_of(node))));

    let children = match node.get("children").and_then(|v| v.as_array()) {
        Some(c) => c,
        None => return,
    };
    let child_prefix = if is_root {
        String::new()
    } else {
        format!("{prefix}{}", if is_last { "   " } else { "│  " })
    };
    for (i, child) in children.iter().enumerate() {
        collect_rows(child, &child_prefix, i + 1 == children.len(), false, out);
    }
}

/// Human label for a resource node, by kind.
fn node_label(node: &QueryValue) -> String {
    let name = node["name"].as_str().unwrap_or("?");
    match node["kind"].as_str().unwrap_or("") {
        "root" => "/".to_string(),
        "database" => format!("db {name}"),
        "store" => format!("store {name}"),
        "table" => format!("table {name}"),
        other => format!("{other} {name}"),
    }
}

/// `owner:group` label, preferring resolved names over numeric ids.
fn owner_group(node: &QueryValue) -> String {
    let owner = node["owner_name"]
        .as_str()
        .map(str::to_string)
        .unwrap_or_else(|| node["owner"].as_u64().unwrap_or(0).to_string());
    let group = node["group_name"]
        .as_str()
        .map(str::to_string)
        .or_else(|| node["group"].as_u64().map(|g| g.to_string()))
        .unwrap_or_else(|| "-".to_string());
    format!("{owner}:{group}")
}

fn mode_of(node: &QueryValue) -> u16 {
    node["mode"].as_u64().unwrap_or(0) as u16
}

/// POSIX `rwx` rendering of a mode, with the setuid bit folding into the
/// owner-execute slot (`s`/`S` like `ls -l`).
pub fn mode_str(mode: u16) -> String {
    let bit = |b: u16, c: char| if mode & b != 0 { c } else { '-' };
    let setuid = mode & 0o4000 != 0;
    let owner_x = mode & 0o100 != 0;
    let owner_x_char = match (setuid, owner_x) {
        (true, true) => 's',
        (true, false) => 'S',
        (false, true) => 'x',
        (false, false) => '-',
    };
    let mut s = String::with_capacity(9);
    s.push(bit(0o400, 'r'));
    s.push(bit(0o200, 'w'));
    s.push(owner_x_char);
    s.push(bit(0o040, 'r'));
    s.push(bit(0o020, 'w'));
    s.push(bit(0o010, 'x'));
    s.push(bit(0o004, 'r'));
    s.push(bit(0o002, 'w'));
    s.push(bit(0o001, 'x'));
    s
}

/// Append rows, aligning the `owner:group` and `mode` columns.
fn push_aligned(out: &mut String, rows: &[(String, String, String)]) {
    let tree_w = rows
        .iter()
        .map(|(l, _, _)| l.chars().count())
        .max()
        .unwrap_or(0);
    let og_w = rows
        .iter()
        .map(|(_, og, _)| og.chars().count())
        .max()
        .unwrap_or(0);
    for (line, og, mode) in rows {
        out.push_str(&format!(
            "{line:<tree_w$}   {og:<og_w$}   {mode}\n",
            tree_w = tree_w,
            og_w = og_w,
        ));
    }
}
