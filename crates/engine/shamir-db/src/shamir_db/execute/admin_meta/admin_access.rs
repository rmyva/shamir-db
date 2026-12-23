//! Admin handlers: Chmod, Chown, Chgrp, CreateGroup, DropGroup, RenameGroup, AddGroupMember, RemoveGroupMember, AccessTree.

use crate::access::{Action, Actor, ResourceMeta, ResourcePath};
use crate::query::batch::{BatchError, BatchOp};
use crate::query::read::QueryResult;
use crate::types::value::QueryValue;
use shamir_types::access::OWNER_SYSTEM;
use shamir_types::mpack;

use super::admin_dispatch::{resource_migration_target, ShamirAdminExecutor};
use super::helpers::{admin_result, admin_typed_result};
use shamir_query_types::read::receipts::{
    AccessAckReceipt, AccessGroup, AccessPrincipal, AccessPrincipals, AccessTreeNode,
    AccessTreeReceipt, ChgrpAckReceipt, ChmodAckReceipt, ChownAckReceipt, TypedReplyDto,
};

use crate::types::common::TMap;

/// Shared error code for every "target id does not resolve to a real
/// principal/group" rejection below (`chown`'s OWNER_SYSTEM guard and
/// resolver-gated owner check, `chgrp`'s group check, `add_group_member`'s
/// group-id check and resolver-gated member check) — kept identical so
/// callers can pattern-match on one code regardless of which op tripped it.
const ERR_INVALID_OWNER: &str = "invalid_owner";

/// Strictly convert an `access_tree` payload to the frozen reply id 16 DTO.
fn access_tree_receipt(tree: &QueryValue) -> Result<AccessTreeReceipt, BatchError> {
    let err = |msg: String| BatchError::QueryError {
        alias: String::new(),
        message: msg,
        code: None,
    };
    let top = match tree {
        QueryValue::Map(m) => m,
        _ => return Err(err("access tree payload must be a map".to_string())),
    };
    let resources = access_node(
        top.get("resources")
            .ok_or_else(|| err("access tree is missing 'resources'".to_string()))?,
        "resources",
        &err,
    )?;
    let functions = match top.get("functions") {
        Some(QueryValue::List(items)) => {
            let mut nodes = Vec::with_capacity(items.len());
            for item in items {
                nodes.push(access_node(item, "function node", &err)?);
            }
            nodes
        }
        _ => return Err(err("access tree 'functions' must be a list".to_string())),
    };
    let principals = match top.get("principals") {
        Some(QueryValue::Map(m)) => m,
        _ => return Err(err("access tree 'principals' must be a map".to_string())),
    };
    let mut users = Vec::new();
    if let Some(QueryValue::List(items)) = principals.get("users") {
        for item in items {
            users.push(access_principal(item, "principal user", &err)?);
        }
    }
    let mut groups = Vec::new();
    if let Some(QueryValue::List(items)) = principals.get("groups") {
        for item in items {
            groups.push(access_group(item, &err)?);
        }
    }
    Ok(AccessTreeReceipt {
        resources,
        functions,
        principals: AccessPrincipals { users, groups },
    })
}

fn access_u64(
    v: &QueryValue,
    member: &str,
    err: &dyn Fn(String) -> BatchError,
) -> Result<u64, BatchError> {
    match v {
        QueryValue::Int(i) if *i >= 0 => u64::try_from(*i)
            .map_err(|_| err(format!("access tree member '{member}' out of range"))),
        _ => Err(err(format!(
            "access tree member '{member}' must be a non-negative integer"
        ))),
    }
}

fn access_str(
    v: &QueryValue,
    member: &str,
    err: &dyn Fn(String) -> BatchError,
) -> Result<String, BatchError> {
    v.as_str()
        .map(str::to_owned)
        .ok_or_else(|| err(format!("access tree member '{member}' must be a string")))
}

fn access_bool(
    v: &QueryValue,
    member: &str,
    err: &dyn Fn(String) -> BatchError,
) -> Result<bool, BatchError> {
    match v {
        QueryValue::Bool(b) => Ok(*b),
        _ => Err(err(format!(
            "access tree member '{member}' must be a boolean"
        ))),
    }
}

fn access_opt<T: Clone>(
    m: &TMap<String, QueryValue>,
    key: &str,
    value_of: impl Fn(QueryValue) -> Result<T, BatchError>,
) -> Result<Option<Option<T>>, BatchError> {
    match m.get(key) {
        Some(QueryValue::Null) => Ok(Some(None)),
        Some(v) => Ok(Some(Some(value_of(v.clone())?))),
        None => Ok(None),
    }
}

fn access_node(
    v: &QueryValue,
    what: &str,
    err: &dyn Fn(String) -> BatchError,
) -> Result<AccessTreeNode, BatchError> {
    let map_err = || err(format!("access tree {what} must be a map"));
    let m = match v {
        QueryValue::Map(m) => m,
        _ => return Err(map_err()),
    };
    let need = |key: &str| -> Result<QueryValue, BatchError> {
        m.get(key)
            .cloned()
            .ok_or_else(|| err(format!("access tree node is missing '{key}'")))
    };
    let children = match m.get("children") {
        Some(QueryValue::List(items)) => {
            let mut nodes = Vec::with_capacity(items.len());
            for item in items {
                nodes.push(access_node(item, "resource child node", &err)?);
            }
            Some(Some(nodes))
        }
        Some(_) => {
            return Err(err(
                "access tree resource node 'children' must be a list".to_string()
            ))
        }
        None => None,
    };
    Ok(AccessTreeNode {
        name: access_str(&need("name")?, "name", &err)?,
        kind: access_str(&need("kind")?, "kind", &err)?,
        owner: access_u64(&need("owner")?, "owner", &err)?,
        owner_name: access_opt(m, "owner_name", |v| {
            v.as_str()
                .map(str::to_owned)
                .ok_or_else(|| err("access tree node 'owner_name' must be a string".to_string()))
        })?,
        group: access_opt(m, "group", |v| access_u64(&v, "group", &err))?,
        group_name: access_opt(m, "group_name", |v| {
            v.as_str()
                .map(str::to_owned)
                .ok_or_else(|| err("access tree node 'group_name' must be a string".to_string()))
        })?,
        mode: access_u64(&need("mode")?, "mode", &err)? as u32,
        setuid: access_bool(&need("setuid")?, "setuid", &err)?,
        children,
        builtin: access_opt(m, "builtin", |v| access_bool(&v, "builtin", &err))?,
    })
}

fn access_principal(
    v: &QueryValue,
    what: &str,
    err: &dyn Fn(String) -> BatchError,
) -> Result<AccessPrincipal, BatchError> {
    let m = match v {
        QueryValue::Map(m) => m,
        _ => return Err(err(format!("access tree {what} must be a map"))),
    };
    Ok(AccessPrincipal {
        id: access_u64(
            m.get("id")
                .ok_or_else(|| err(format!("{what} is missing 'id'")))?,
            "id",
            &err,
        )?,
        name: access_str(
            m.get("name")
                .ok_or_else(|| err(format!("{what} is missing 'name'")))?,
            "name",
            &err,
        )?,
    })
}

fn access_group(
    v: &QueryValue,
    err: &dyn Fn(String) -> BatchError,
) -> Result<AccessGroup, BatchError> {
    let m = match v {
        QueryValue::Map(m) => m,
        _ => return Err(err("access tree group must be a map".to_string())),
    };
    let mut members = Vec::new();
    match m.get("members") {
        Some(QueryValue::List(items)) => {
            for item in items {
                let pm = match item {
                    QueryValue::Map(pm) => pm,
                    _ => {
                        return Err(err("group member must be a map".to_string()));
                    }
                };
                members.push(AccessPrincipal {
                    id: access_u64(
                        pm.get("id")
                            .ok_or_else(|| err("group member is missing 'id'".to_string()))?,
                        "id",
                        &err,
                    )?,
                    name: pm
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string(),
                });
            }
        }
        _ => return Err(err("access tree group 'members' must be a list".to_string())),
    }
    Ok(AccessGroup {
        id: access_u64(
            m.get("id")
                .ok_or_else(|| err("access tree group is missing 'id'".to_string()))?,
            "id",
            &err,
        )?,
        name: access_str(
            m.get("name")
                .ok_or_else(|| err("access tree group is missing 'name'".to_string()))?,
            "name",
            &err,
        )?,
        members,
    })
}

impl ShamirAdminExecutor {
    /// Existence check for a group id: groups ARE id-keyed (a direct point
    /// lookup via `load_group`, not a scan), so a group-id-exists check has
    /// always been possible unconditionally — unlike the user-id-exists
    /// checks, which had to wait for task #559's `PrincipalResolver` and are
    /// gated on one being installed (task #561). Used by
    /// `handle_add_group_member` to validate the group side of a
    /// `GroupRef::Id` (which `resolve_group_id` passes through unchecked) and
    /// by `handle_chgrp` to validate `op.group` (task #561 §2).
    pub(super) async fn group_id_exists(&self, group_id: u64) -> Result<bool, BatchError> {
        let err = |msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: None,
        };
        Ok(self
            .shamir
            .system_store()
            .load_group(group_id)
            .await
            .map_err(|e| err(e.to_string()))?
            .is_some())
    }
}

impl ShamirAdminExecutor {
    /// Apply `change` to the metadata of a catalogued resource. The control
    /// lock is held across the ACL check, the read and the write, so no drop or
    /// rename hands the name to another resource in between. Function metadata
    /// has its own lock and is not changed here.
    async fn change_resource_meta(
        &self,
        path: &ResourcePath,
        change: impl FnOnce(&mut ResourceMeta) + Send,
    ) -> Result<(), BatchError> {
        let err = |message: String| BatchError::QueryError {
            alias: String::new(),
            message,
            code: None,
        };
        let control = self.shamir.lock_replication_control().await;
        self.shamir
            .authorize_access(&self.actor, path, Action::Manage)
            .await
            .map_err(|e| BatchError::query_coded("", "access_denied", e.to_string()))?;
        let mut meta = self
            .shamir
            .resource_meta(path)
            .await
            .map_err(|e| err(e.to_string()))?;
        change(&mut meta);
        match path {
            ResourcePath::Table { db, store, table } => {
                self.shamir
                    .set_table_resource_meta_locked(db, store, table, &meta, &control)
                    .await
            }
            _ => self.shamir.set_resource_meta(path, &meta).await,
        }
        .map_err(|e| err(e.to_string()))
    }

    pub(super) async fn handle_chmod(
        &self,
        op: &crate::query::admin::ChmodOp,
    ) -> Result<QueryResult, BatchError> {
        let err = |msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: None,
        };
        let err_code = |code: &str, msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: Some(code.to_string()),
        };
        let err_access =
            |e: shamir_types::access::AccessError| err_code("access_denied", e.to_string());

        let path = op
            .chmod
            .to_path()
            .ok_or_else(|| err("invalid resource reference".to_string()))?;
        let _reservation = self
            .authorize_admin_target_write(
                resource_migration_target(&op.chmod),
                &path,
                Action::Manage,
            )
            .await?;
        if let ResourcePath::Function { name } = &path {
            let mode = op.mode;
            self.shamir
                .update_function_resource_meta(
                    name,
                    |mut current| {
                        if !crate::access::permits(&self.actor, &current, Action::Manage, false) {
                            return Err(err_access(shamir_types::access::AccessError {
                                actor: self.actor.clone(),
                                path: path.to_string(),
                                action: Action::Manage,
                            }));
                        }
                        current.mode = mode;
                        Ok(current)
                    },
                    |e| err(e.to_string()),
                )
                .await?;
        } else {
            self.change_resource_meta(&path, |meta| meta.mode = op.mode)
                .await?;
        }
        admin_typed_result(TypedReplyDto::AccessAck(AccessAckReceipt::Chmod(
            ChmodAckReceipt {
                resource: op.chmod.clone(),
                mode: op.mode,
            },
        )))
    }

    pub(super) async fn handle_chown(
        &self,
        op: &crate::query::admin::ChownOp,
    ) -> Result<QueryResult, BatchError> {
        let err = |msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: None,
        };
        let err_code = |code: &str, msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: Some(code.to_string()),
        };
        let err_access =
            |e: shamir_types::access::AccessError| err_code("access_denied", e.to_string());

        let path = op
            .chown
            .to_path()
            .ok_or_else(|| err("invalid resource reference".to_string()))?;
        let _reservation = self
            .authorize_admin_target_write(
                resource_migration_target(&op.chown),
                &path,
                Action::Manage,
            )
            .await?;

        // Forbid handing a resource to OWNER_SYSTEM unless the actor already
        // bypasses the gate (System, or a real superuser session — Admin) —
        // otherwise a non-admin owner (who only needed to hold Manage to
        // reach this handler) could one-way lock themselves (or anyone
        // else's resource they manage) out: only System/Admin can Manage a
        // System-owned resource thereafter. `Actor::Admin` must be included
        // here (not just `System`) because `session_actor` maps every real
        // superuser wire session to `Actor::Admin(principal64(..))`, never
        // to bare `Actor::System` (task #555) — without this, no live
        // superuser session could ever legitimately chown to System.
        if op.owner == OWNER_SYSTEM && !matches!(self.actor, Actor::System | Actor::Admin(_)) {
            return Err(err_code(
                ERR_INVALID_OWNER,
                "chown to the System owner is only permitted for the System actor".to_string(),
            ));
        }
        // Task #561: when a `PrincipalResolver` is installed, require the
        // (non-`OWNER_SYSTEM`) owner id to resolve to a real principal before
        // writing it into the catalogue. This is the user-target half of
        // task #543's originally-deferred validation, now coherent because
        // task #559 landed a real resolver backed by the durable
        // `FjallUserDirectory`. GATED on a resolver being installed: chown is
        // a core ACL op that has never required an injected port, and
        // hard-failing it in every embedded/no-directory deployment (and the
        // many tests that build a bare `ShamirDb` without one) would be
        // unjustified scope creep — absence means "cannot check, so don't".
        if op.owner != OWNER_SYSTEM {
            if let Some(resolver) = self.shamir.principal_resolver() {
                if resolver.resolve(op.owner).is_none() {
                    return Err(err_code(
                        ERR_INVALID_OWNER,
                        format!(
                            "chown target owner id {} does not resolve to a known principal",
                            op.owner
                        ),
                    ));
                }
            }
        }

        if let ResourcePath::Function { name } = &path {
            let owner = Actor::from_owner_id(op.owner);
            self.shamir
                .update_function_resource_meta(
                    name,
                    |mut current| {
                        if !crate::access::permits(&self.actor, &current, Action::Manage, false) {
                            return Err(err_access(shamir_types::access::AccessError {
                                actor: self.actor.clone(),
                                path: path.to_string(),
                                action: Action::Manage,
                            }));
                        }
                        current.owner = owner;
                        Ok(current)
                    },
                    |e| err(e.to_string()),
                )
                .await?;
        } else {
            let owner = Actor::from_owner_id(op.owner);
            self.change_resource_meta(&path, |meta| meta.owner = owner)
                .await?;
        }
        admin_typed_result(TypedReplyDto::AccessAck(AccessAckReceipt::Chown(
            ChownAckReceipt {
                resource: op.chown.clone(),
                owner: op.owner,
            },
        )))
    }

    pub(super) async fn handle_chgrp(
        &self,
        op: &crate::query::admin::ChgrpOp,
    ) -> Result<QueryResult, BatchError> {
        let err = |msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: None,
        };
        let err_code = |code: &str, msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: Some(code.to_string()),
        };
        let err_access =
            |e: shamir_types::access::AccessError| err_code("access_denied", e.to_string());

        let path = op
            .chgrp
            .to_path()
            .ok_or_else(|| err("invalid resource reference".to_string()))?;
        let _reservation = self
            .authorize_admin_target_write(
                resource_migration_target(&op.chgrp),
                &path,
                Action::Manage,
            )
            .await?;

        // Task #561: when `op.group` is `Some(gid)`, require the group to
        // actually exist via the already-existing `group_id_exists` point
        // lookup. This is UNCONDITIONAL (no resolver/port dependency) — groups
        // have always been directly, id-keyed checkable, so this half of
        // task #543's deferred validation never depended on the identity-model
        // work (#548/#549, closed by #559). `None` (clearing the group) is
        // never checked — there is nothing to validate against.
        if let Some(gid) = op.group {
            if !self.group_id_exists(gid).await? {
                return Err(err_code(
                    ERR_INVALID_OWNER,
                    format!("chgrp target group id {gid} does not exist"),
                ));
            }
        }

        if let ResourcePath::Function { name } = &path {
            self.shamir
                .update_function_resource_meta(
                    name,
                    |mut current| {
                        if !crate::access::permits(&self.actor, &current, Action::Manage, false) {
                            return Err(err_access(shamir_types::access::AccessError {
                                actor: self.actor.clone(),
                                path: path.to_string(),
                                action: Action::Manage,
                            }));
                        }
                        current.group = op.group;
                        Ok(current)
                    },
                    |e| err(e.to_string()),
                )
                .await?;
        } else {
            self.change_resource_meta(&path, |meta| meta.group = op.group)
                .await?;
        }
        admin_typed_result(TypedReplyDto::AccessAck(AccessAckReceipt::Chgrp(
            ChgrpAckReceipt {
                resource: op.chgrp.clone(),
                group: op.group,
            },
        )))
    }

    pub(super) async fn handle_create_group(
        &self,
        op: &crate::query::admin::CreateGroupOp,
    ) -> Result<QueryResult, BatchError> {
        let err = |msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: None,
        };
        let err_code = |code: &str, msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: Some(code.to_string()),
        };
        let err_access =
            |e: shamir_types::access::AccessError| err_code("access_denied", e.to_string());

        // Groups are global; managing them requires Manage on the root.
        self.shamir
            .authorize_access(&self.actor, &ResourcePath::Root, Action::Manage)
            .await
            .map_err(err_access)?;
        let group_id = self
            .shamir
            .create_group_as(&op.create_group, &self.actor)
            .await
            .map_err(|e| err(e.to_string()))?;
        Ok(admin_result(mpack!({
            "created_group": @(QueryValue::Str(op.create_group.clone())),
            "group_id": @(QueryValue::Int(group_id as i64)),
        })))?
    }

    pub(super) async fn handle_drop_group(
        &self,
        op: &crate::query::admin::DropGroupOp,
    ) -> Result<QueryResult, BatchError> {
        let err = |msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: None,
        };
        let err_code = |code: &str, msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: Some(code.to_string()),
        };

        // if_exists: resolve_group_id may fail for non-existent group → no-op.
        let group_id = match self.shamir.resolve_group_id(&op.drop_group).await {
            Ok(id) => id,
            Err(e) => {
                if op.if_exists {
                    return Ok(admin_result(mpack!({
                        "dropped_group_id": @(QueryValue::Null),
                        "existed": false,
                    })))?;
                }
                return Err(err(e.to_string()));
            }
        };
        // Groups are managed by EITHER Manage(Root) OR Manage(Group{name})
        // (task #552) — a group's own creator can drop it without needing
        // global root admin. Checked HERE, at the actual wire entry point,
        // not just inside `drop_group_as` — a prior revision left this
        // dispatcher's own unconditional Manage(Root)-only check in place,
        // which pre-rejected every non-Root-Manage caller before the OR-gate
        // inside `drop_group_as` was ever reached, making the whole feature
        // unreachable from any real client.
        self.shamir
            .authorize_group_manage_or_root(group_id, &self.actor)
            .await
            .map_err(|e| err_code("access_denied", e.to_string()))?;
        self.shamir
            .drop_group_as(group_id, &self.actor)
            .await
            .map_err(|e| err(e.to_string()))?;
        Ok(admin_result(mpack!({
            "dropped_group_id": @(QueryValue::Int(group_id as i64)),
            "existed": true,
        })))?
    }

    pub(super) async fn handle_rename_group(
        &self,
        op: &crate::query::admin::RenameGroupOp,
    ) -> Result<QueryResult, BatchError> {
        let err = |msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: None,
        };
        let err_code = |code: &str, msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: Some(code.to_string()),
        };

        // Resolve the source group; rename requires it to exist (no if_exists).
        let group_id = self
            .shamir
            .resolve_group_id(&op.rename_group)
            .await
            .map_err(|e| err(e.to_string()))?;
        // Groups are managed by EITHER Manage(Root) OR Manage(Group{name})
        // (task #552) — see `handle_drop_group`'s comment for why this must
        // be checked here, at the wire entry point, not just inside
        // `rename_group_as` (which re-checks redundantly, by design).
        self.shamir
            .authorize_group_manage_or_root(group_id, &self.actor)
            .await
            .map_err(|e| err_code("access_denied", e.to_string()))?;
        self.shamir
            .rename_group_as(&op.rename_group, &op.to, &self.actor)
            .await
            .map_err(|e| err(e.to_string()))?;
        Ok(admin_result(mpack!({
            "renamed_group": @(QueryValue::Int(group_id as i64)),
            "to": @(QueryValue::Str(op.to.clone())),
        })))?
    }

    pub(super) async fn handle_add_group_member(
        &self,
        op: &crate::query::admin::AddGroupMemberOp,
    ) -> Result<QueryResult, BatchError> {
        let err = |msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: None,
        };
        let err_code = |code: &str, msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: Some(code.to_string()),
        };

        let group_id = self
            .shamir
            .resolve_group_id(&op.add_group_member)
            .await
            .map_err(|e| err(e.to_string()))?;
        // Groups are managed by EITHER Manage(Root) OR Manage(Group{name})
        // (task #552) — see `handle_drop_group`'s comment for why this must
        // be checked here, at the wire entry point, not just inside
        // `add_group_member_as` (which re-checks redundantly, by design).
        // Checked BEFORE the `GroupRef::Id` existence check below so an
        // unauthorized caller learns nothing about whether a numeric group
        // id is real.
        self.shamir
            .authorize_group_manage_or_root(group_id, &self.actor)
            .await
            .map_err(|e| err_code("access_denied", e.to_string()))?;

        // `resolve_group_id` only validates existence for `GroupRef::Name`
        // (it scans `load_groups()` for a match); `GroupRef::Id { id }`
        // passes the id straight through with NO existence check. Without
        // this, `add_group_member(GroupRef::Id { id: <nonexistent> }, ...)`
        // would let `system_store::add_group_member` silently fabricate a
        // phantom group record (empty name, one member) at that id — so
        // the GROUP side still needs an explicit existence check here,
        // covering the `Id` case (the `Name` case is already guaranteed to
        // exist by `resolve_group_id`, so this is a cheap no-op there).
        if !self.group_id_exists(group_id).await? {
            return Err(err_code(
                ERR_INVALID_OWNER,
                format!("add_group_member target group id {group_id} does not exist"),
            ));
        }

        // `op.user` is a wire-supplied u64 that feeds `QueryValue::Int`
        // (i64-based) below — an `op.user > i64::MAX` would silently wrap to
        // a negative number on `as i64`. Reject it explicitly rather than
        // let it through with surprising/undefined filtering behavior.
        if op.user > i64::MAX as u64 {
            return Err(err_code(
                "query",
                format!("member user id {} exceeds the valid i64 range", op.user),
            ));
        }

        // Task #561: when a `PrincipalResolver` is installed, require the
        // member id (`op.user`) to resolve to a real principal before adding
        // it to the group. This is the user-target half of task #543's
        // originally-deferred validation for this op, now coherent because
        // task #559 landed a real resolver. GATED on a resolver being
        // installed (same rationale as `handle_chown`'s owner check): absence
        // means "cannot check, so don't". The GROUP-side check above is
        // unaffected (it is unconditional and closes a narrower, orthogonal
        // gap — `resolve_group_id` never validates `GroupRef::Id`).
        if let Some(resolver) = self.shamir.principal_resolver() {
            if resolver.resolve(op.user).is_none() {
                return Err(err_code(
                    ERR_INVALID_OWNER,
                    format!(
                        "add_group_member target user id {} does not resolve to a known principal",
                        op.user
                    ),
                ));
            }
        }

        self.shamir
            .add_group_member_as(group_id, op.user, &self.actor)
            .await
            .map_err(|e| err(e.to_string()))?;
        Ok(admin_result(mpack!({
            "added_to_group": @(QueryValue::Int(group_id as i64)),
            "user": @(QueryValue::Int(op.user as i64)),
        })))?
    }

    pub(super) async fn handle_remove_group_member(
        &self,
        op: &crate::query::admin::RemoveGroupMemberOp,
    ) -> Result<QueryResult, BatchError> {
        let err = |msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: None,
        };
        let err_code = |code: &str, msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: Some(code.to_string()),
        };

        let group_id = self
            .shamir
            .resolve_group_id(&op.remove_group_member)
            .await
            .map_err(|e| err(e.to_string()))?;
        // Groups are managed by EITHER Manage(Root) OR Manage(Group{name})
        // (task #552) — see `handle_drop_group`'s comment for why this must
        // be checked here, at the wire entry point, not just inside
        // `remove_group_member_as` (which re-checks redundantly, by design).
        self.shamir
            .authorize_group_manage_or_root(group_id, &self.actor)
            .await
            .map_err(|e| err_code("access_denied", e.to_string()))?;

        // `op.user` is a wire-supplied u64 that feeds `QueryValue::Int`
        // (i64-based) below — an `op.user > i64::MAX` would silently wrap to
        // a negative number on `as i64`. Reject it explicitly rather than
        // let it through with surprising/undefined filtering behavior.
        if op.user > i64::MAX as u64 {
            return Err(err_code(
                "query",
                format!("member user id {} exceeds the valid i64 range", op.user),
            ));
        }

        // Deliberately NOT validating op.user's existence here (unlike
        // add_group_member): removing a membership is a set-removal —
        // removing an id that was never a member (because it never
        // resolved to a real user, or because it already isn't a member)
        // is a harmless, idempotent no-op, not a state that can orphan or
        // dangling-write anything. Nothing is created or written that
        // didn't already (potentially) exist.
        self.shamir
            .remove_group_member_as(group_id, op.user, &self.actor)
            .await
            .map_err(|e| err(e.to_string()))?;
        Ok(admin_result(mpack!({
            "removed_from_group": @(QueryValue::Int(group_id as i64)),
            "user": @(QueryValue::Int(op.user as i64)),
        })))?
    }

    pub(super) async fn handle_access_tree(
        &self,
        batch_op: &BatchOp,
    ) -> Result<QueryResult, BatchError> {
        let BatchOp::AccessTree(op) = batch_op else {
            unreachable!("handle_access_tree called with non-AccessTree op");
        };

        let err = |msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: None,
        };
        let err_code = |code: &str, msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: Some(code.to_string()),
        };
        let err_access =
            |e: shamir_types::access::AccessError| err_code("access_denied", e.to_string());

        // Admin-only: reading the whole access fabric requires
        // `Manage` on the root. `System` bypasses; a non-admin
        // `User` actor is denied here.
        self.shamir
            .authorize_access(&self.actor, &ResourcePath::Root, Action::Manage)
            .await
            .map_err(err_access)?;
        let tree = self
            .shamir
            .access_tree(op.depth, op.db.as_deref())
            .await
            .map_err(|e| err(e.to_string()))?;
        let receipt = access_tree_receipt(&tree)?;
        admin_typed_result(TypedReplyDto::AccessTree(receipt))
    }
}
