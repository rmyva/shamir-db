use shamir_collections::TFxMap;
use shamir_types::types::common::new_map;
use shamir_types::types::value::QueryValue;

use crate::access::{AccessError, Action, Actor, Mode, ResourceMeta, ResourcePath};
use crate::query::batch::{AccessGate, BatchOp};

use super::super::ShamirDb;
use super::batch_gate::AclMemo;
use super::meta::checked_meta;

#[async_trait::async_trait]
impl AccessGate for ShamirDb {
    async fn check(
        &self,
        actor: &Actor,
        path: &ResourcePath,
        action: Action,
    ) -> Result<(), AccessError> {
        self.authorize_access(actor, path, action).await
    }
}

impl ShamirDb {
    /// Who may read the field dictionary of a repository: `Read` on the
    /// repository, or `Read` or `Write` on one of its tables. Ids are small
    /// and can be probed, so no part of a dictionary is secret from someone
    /// who works with any of it. The refusal is that of the repository.
    pub async fn authorize_dictionary_read(
        &self,
        actor: &Actor,
        db: &str,
        repo: &str,
    ) -> Result<(), AccessError> {
        self.dictionary_pass().authorize_read(actor, db, repo).await
    }

    /// Who may register field names in a repository: `Write` on the
    /// repository or on one of its tables. The refusal is that of the
    /// repository.
    pub async fn authorize_dictionary_write(
        &self,
        actor: &Actor,
        db: &str,
        repo: &str,
    ) -> Result<(), AccessError> {
        self.dictionary_pass()
            .authorize((actor, db, repo), Action::Write, &[Action::Write])
            .await
    }

    /// Dictionary read checks of one sitting: they share what they look up, and
    /// the table catalogue is read once for all of them.
    pub fn dictionary_pass(&self) -> DictionaryPass<'_> {
        DictionaryPass {
            db: self,
            memo: AclMemo::default(),
            tables_read: false,
        }
    }

    /// Whether a network server may pass an admin `op` of a non-superuser on to
    /// the engine. Schema rules are refused by their handler without `Manage` on
    /// the table. Compiling `shamir` source, which stays in process, needs
    /// `Execute` on `compiler://`. Rust source runs on the host behind a scan
    /// that is no sandbox: it, validators, uploaded bytes and grants of egress or
    /// secrets do not pass.
    pub async fn admitted_by_rights(&self, actor: &Actor, op: &BatchOp) -> bool {
        let compiles_shamir = match op {
            BatchOp::SetTableSchema(_)
            | BatchOp::AddSchemaRule(_)
            | BatchOp::RemoveSchemaRule(_) => return true,
            BatchOp::CreateFunction(op) => {
                op.lang.as_deref() == Some("shamir")
                    && op.source.is_some()
                    && op.wasm.is_none()
                    && op.net_grants.is_empty()
                    && op.secret_grants.is_empty()
            }
            BatchOp::CheckFunction(op) => {
                let spec = &op.check_function;
                spec.lang.as_deref() == Some("shamir")
                    && spec.source.is_some()
                    && spec.wasm.is_none()
            }
            _ => return false,
        };
        compiles_shamir
            && self
                .authorize_access(actor, &ResourcePath::WasmCompiler, Action::Execute)
                .await
                .is_ok()
    }
}

/// See [`ShamirDb::dictionary_pass`].
pub struct DictionaryPass<'a> {
    db: &'a ShamirDb,
    memo: AclMemo,
    tables_read: bool,
}

impl DictionaryPass<'_> {
    /// [`ShamirDb::authorize_dictionary_read`] within this sitting.
    pub async fn authorize_read(
        &mut self,
        actor: &Actor,
        db: &str,
        repo: &str,
    ) -> Result<(), AccessError> {
        self.authorize(
            (actor, db, repo),
            Action::Read,
            &[Action::Read, Action::Write],
        )
        .await
    }

    async fn authorize(
        &mut self,
        (actor, db, repo): (&Actor, &str, &str),
        on_store: Action,
        on_a_table: &[Action],
    ) -> Result<(), AccessError> {
        let store = ResourcePath::store(db, repo);
        let Err(denial) = self
            .db
            .authorize_access_in(actor, &store, on_store, Some(&self.memo))
            .await
        else {
            return Ok(());
        };
        if self.allows_on_a_table(actor, db, repo, on_a_table).await {
            Ok(())
        } else {
            Err(denial)
        }
    }

    /// Whether `actor` may take one of `actions` on some table of `repo`.
    async fn allows_on_a_table(
        &mut self,
        actor: &Actor,
        db: &str,
        repo: &str,
        actions: &[Action],
    ) -> bool {
        let Some(instance) = self.db.get_db(db).and_then(|db| db.get_repo(repo)) else {
            return false;
        };
        // A repository that is closed to traversal closes all its tables.
        let store = ResourcePath::store(db, repo);
        if self
            .db
            .authorize_access_in(actor, &store, Action::Execute, Some(&self.memo))
            .await
            .is_err()
        {
            return false;
        }
        self.remember_table_metas().await;
        for table in instance.list_table_names() {
            let path = ResourcePath::table(db, repo, table);
            for &action in actions {
                if self
                    .db
                    .authorize_access_in(actor, &path, action, Some(&self.memo))
                    .await
                    .is_ok()
                {
                    return true;
                }
            }
        }
        false
    }

    /// Reads the metadata of all tables at once: a lookup of one scans the
    /// catalogue. What is not found here is looked up when checked.
    async fn remember_table_metas(&mut self) {
        if self.tables_read {
            return;
        }
        let Ok(rows) = self.db.system_store.load_tables().await else {
            return;
        };
        self.tables_read = true;
        for row in &rows {
            let text = |field: &str| row.get(field).and_then(QueryValue::as_str);
            let (Some(db), Some(repo), Some(table)) =
                (text("db_name"), text("repo_name"), text("table_name"))
            else {
                continue;
            };
            let Ok(meta) = checked_meta(row, "table") else {
                continue;
            };
            let path = ResourcePath::table(db, repo, table);
            // Of several rows the first counts, as in a single lookup.
            if self.memo.meta(path.as_ref()).is_none() {
                self.memo.insert_meta(path.as_ref(), meta);
            }
        }
    }
}

/// Build one access-tree node as a [`QueryValue`] map, resolving the
/// owner/group ids to names via the supplied lookups. Callers attach
/// `children` afterwards (leaf nodes keep the empty list; functions drop it).
pub(super) fn access_node(
    name: &str,
    kind: &str,
    meta: &ResourceMeta,
    name_of: &TFxMap<u64, String>,
    group_name_of: &TFxMap<u64, String>,
) -> QueryValue {
    let owner_id = meta.owner.to_owner_id();
    let mut m = new_map();
    m.insert("name".to_string(), QueryValue::Str(name.to_string()));
    m.insert("kind".to_string(), QueryValue::Str(kind.to_string()));
    m.insert("owner".to_string(), QueryValue::Int(owner_id as i64));
    m.insert(
        "owner_name".to_string(),
        name_of
            .get(&owner_id)
            .map(|n| QueryValue::Str(n.clone()))
            .unwrap_or(QueryValue::Null),
    );
    m.insert(
        "group".to_string(),
        meta.group
            .map(|g| QueryValue::Int(g as i64))
            .unwrap_or(QueryValue::Null),
    );
    m.insert(
        "group_name".to_string(),
        meta.group
            .and_then(|g| group_name_of.get(&g))
            .map(|n| QueryValue::Str(n.clone()))
            .unwrap_or(QueryValue::Null),
    );
    m.insert("mode".to_string(), QueryValue::Int(meta.mode as i64));
    m.insert(
        "setuid".to_string(),
        QueryValue::Bool(Mode::is_setuid(meta.mode)),
    );
    m.insert("children".to_string(), QueryValue::List(Vec::new()));
    QueryValue::Map(m)
}
