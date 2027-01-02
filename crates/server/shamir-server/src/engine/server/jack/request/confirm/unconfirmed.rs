//! What a request leaves unconfirmed. The server has a code for it and names no
//! operation; its texts are for its own log.

use shamir_query_named::server::{NamedOperation, NamedRequest};
use shamir_query_types::admin::types::schema_migration::{
    SchemaMigrationAdminOp, SchemaMigrationOp, SchemaMigrationSubmission,
};
use shamir_query_types::admin::{GroupRef, ResourceRef};
use shamir_query_types::batch::{BatchOp, BatchRequest};
use shamir_query_types::hmac::{hmac_policy, supplied_hmac, HmacPolicy};
use shamir_query_types::wire::{DbRequest, WireFaultCode};

use super::super::kinds::operation;
use crate::engine::server::jack::reply::{escaped_len, Refusal};

/// Operations of each kind that are named; the others are counted.
const MAX_NAMED: usize = 16;

/// Bytes of a place that are shown, and those where they do not fit.
const MAX_PLACE_BYTES: usize = 160;
const MAX_NAME_CHARS: usize = 64;

/// The longest refusal of this kind, where the reply limit allows it.
const MAX_BYTES: usize = 4096;

/// The operations of a request that have to be confirmed and are not.
#[derive(Debug, Default)]
pub(in crate::engine::server::jack) struct Unconfirmed {
    /// Those that lack the word.
    bare: Found,
    /// Those that no word helps where they stand.
    in_migration: Found,
}

/// Operations of one kind, in the order of the text.
#[derive(Debug, Default)]
struct Found {
    named: Vec<LocatedOperation>,
    count: usize,
}

/// One refused operation, its request place and the complete named target.
#[derive(Debug)]
struct LocatedOperation {
    operation: NamedOperation,
    object: Object,
}

/// Full operation target components, rendered within the reply budget.
#[derive(Debug)]
struct Object {
    parts: Vec<(&'static str, String)>,
    cascade: bool,
}

impl Object {
    fn new(mut parts: Vec<(&'static str, String)>) -> Self {
        for (_, name) in &mut parts {
            *name = clip_name(name, MAX_NAME_CHARS);
        }
        Self {
            parts,
            cascade: false,
        }
    }

    fn with_cascade(mut self, cascade: bool) -> Self {
        self.cascade = cascade;
        self
    }

    fn render(&self, name_chars: usize) -> String {
        self.parts
            .iter()
            .map(|(kind, name)| {
                if *kind == "group id"
                    || *kind == "user id"
                    || *kind == "owner id"
                    || *kind == "session handle"
                {
                    format!("{kind} {name}")
                } else if *kind == "all sessions" {
                    "all sessions".to_owned()
                } else if *kind == "on" {
                    format!("on {name}")
                } else if *kind == "group" && name == "none" {
                    format!("{kind} {name}")
                } else {
                    format!("{kind} {}", shown(name, name_chars))
                }
            })
            .collect::<Vec<_>>()
            .join(", ")
            + if self.cascade { " (cascade)" } else { "" }
    }
}

impl Unconfirmed {
    /// Of `draft`, whose confirmed operations have their tags; `None` when it
    /// lacks nothing. An account request of anyone but a superuser is left to
    /// the server, which refuses it for the missing right.
    pub(in crate::engine::server::jack) fn of(
        named: &NamedRequest,
        draft: &DbRequest,
        superuser: bool,
    ) -> Option<Self> {
        let mut found = Self::default();
        match draft {
            DbRequest::Execute { db, batch, .. } | DbRequest::TxExecute { db, batch, .. } => {
                found.add_batch(named, batch, db, &mut Vec::new());
            }
            DbRequest::CreateScramUser { hmac: None, .. }
            | DbRequest::SetSuperuser { hmac: None, .. }
            | DbRequest::SetReplicator { hmac: None, .. }
            | DbRequest::KickSessions { hmac: None, .. }
                if superuser =>
            {
                found.bare.add(|| LocatedOperation {
                    operation: NamedOperation {
                        path: "$".to_owned(),
                        op: operation(draft),
                    },
                    object: request_object(draft),
                });
            }
            _ => {}
        }
        (found.bare.count + found.in_migration.count > 0).then_some(found)
    }

    /// Operations nest at most as deep as the decoder allows.
    fn add_batch(
        &mut self,
        named: &NamedRequest,
        batch: &BatchRequest,
        db: &str,
        slots: &mut Vec<u64>,
    ) {
        for (slot, entry) in &batch.queries {
            slots.push(slot.0);
            match &entry.op {
                BatchOp::Batch(sub) => self.add_batch(named, &sub.batch, db, slots),
                BatchOp::ForEach(each) => self.add_batch(named, &each.batch, db, slots),
                BatchOp::ApplicationSchema(migration) => {
                    self.add_migration(named, migration, db, slots);
                }
                op if hmac_policy(op) == HmacPolicy::Required && supplied_hmac(op).is_none() => {
                    self.bare.add(|| LocatedOperation {
                        operation: operation_at(named, slots),
                        object: operation_object(op, db),
                    });
                }
                _ => {}
            }
            slots.pop();
        }
    }

    /// The migration the server is about to run or to plan: it refuses a gated
    /// operation in it, and does not look at those of the others.
    fn add_migration(
        &mut self,
        named: &NamedRequest,
        migration: &SchemaMigrationAdminOp,
        db: &str,
        slots: &[u64],
    ) {
        let (submission, member): (&SchemaMigrationSubmission, _) = match migration {
            SchemaMigrationAdminOp::ApplicationSchemaStatus(_) => return,
            SchemaMigrationAdminOp::ApplicationSchemaPlan(plan) => {
                let next = plan.expected_predecessor.ordinal.checked_add(1);
                let mut submissions = plan.migrations.iter().enumerate();
                let found = submissions.find(|(_, one)| Some(one.metadata.ordinal) == next);
                let Some((index, submission)) = found else {
                    return;
                };
                (submission, format!("migrations[{index}]"))
            }
            SchemaMigrationAdminOp::ApplyApplicationSchemaMigration(apply) => {
                (&apply.migration, "migration".to_owned())
            }
        };
        for (index, operation) in submission.operations.iter().enumerate() {
            if let Some((op, batch_op)) = gated_in_migration(operation) {
                self.in_migration.add(|| {
                    let mut place = operation_at(named, slots).path;
                    place.push_str(&format!(".payload.{member}.operations[{index}]"));
                    LocatedOperation {
                        operation: NamedOperation { path: place, op },
                        object: operation_object(&batch_op, db),
                    }
                });
            }
        }
    }

    /// Fit named operations and their names to the reply's escaped byte budget.
    pub(in crate::engine::server::jack) fn refusal(&self, reply_bytes: usize) -> Refusal {
        let limit = reply_bytes.min(MAX_BYTES);
        let room = Refusal::message_bytes(limit);
        for (name_chars, place_bytes) in [
            (MAX_NAME_CHARS, MAX_PLACE_BYTES),
            (32, 80),
            (16, 40),
            (4, 1),
            (1, 1),
        ] {
            for shown in (1..=MAX_NAMED).rev() {
                let text = self.text(shown, place_bytes, name_chars);
                if escaped_len(&text) <= room {
                    return Refusal::not_run(WireFaultCode::HmacRequired, text).up_to(limit);
                }
            }
        }
        Refusal::not_run(WireFaultCode::HmacRequired, self.text(1, 1, 1)).up_to(limit)
    }

    /// The operation kind, its full object scope, and request path.
    fn text(&self, shown: usize, place_bytes: usize, name_chars: usize) -> String {
        let mut steps = Vec::new();
        if let Some(list) = self.bare.list(shown, place_bytes, name_chars) {
            steps.push(format!("add \"hmac\": \"confirm\" to {list}"));
        }
        if let Some(list) = self.in_migration.list(shown, place_bytes, name_chars) {
            steps.push(format!(
                "a migration cannot hold what has to be confirmed, so send it in a batch of its \
                 own with \"hmac\": \"confirm\": {list}"
            ));
        }
        format!("not confirmed: {}", steps.join("; "))
    }
}

impl Found {
    fn add(&mut self, operation: impl FnOnce() -> LocatedOperation) {
        self.count += 1;
        if self.named.len() < MAX_NAMED {
            self.named.push(operation());
        }
    }

    fn list(&self, shown_limit: usize, place_bytes: usize, name_chars: usize) -> Option<String> {
        let place = |one: &LocatedOperation| {
            let place = end_of(&one.operation.path, place_bytes);
            format!(
                "{} {} at {place}",
                one.operation.op,
                one.object.render(name_chars)
            )
        };
        let shown: Vec<String> = self.named.iter().take(shown_limit).map(place).collect();
        let more = self.count - shown.len();
        let mut list = shown.join(", ");
        if more > 0 {
            list.push_str(&format!(" and {more} more"));
        }
        (self.count > 0).then_some(list)
    }
}

/// A place too long to be shown is known by its end.
fn end_of(place: &str, max_bytes: usize) -> String {
    if place.len() <= max_bytes {
        return place.to_owned();
    }
    let mut start = place.len() - max_bytes;
    while !place.is_char_boundary(start) {
        start += 1;
    }
    format!("...{}", &place[start..])
}

/// Cut the value once at the largest wire-name allowance; progressively smaller
/// reply budgets cut this already bounded string again only for display.
fn clip_name(name: &str, max_chars: usize) -> String {
    let mut chars = name.chars();
    let clipped: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{clipped}...")
    } else {
        clipped
    }
}

/// Object names are cut on Unicode character boundaries and JSON-quoted.
fn shown(name: &str, max_chars: usize) -> String {
    format!("{:?}", clip_name(name, max_chars))
}

fn operation_at(named: &NamedRequest, slots: &[u64]) -> NamedOperation {
    // The text and the draft are one request, so each slot has its alias.
    named.operation(slots).unwrap_or_else(|| NamedOperation {
        path: "$".to_owned(),
        op: "an operation",
    })
}

fn operation_object(op: &BatchOp, db: &str) -> Object {
    let named = |kind: &'static str, name: &str| (kind, name.to_owned());
    match op {
        BatchOp::DropDb(op) => {
            Object::new(vec![named("database", &op.drop_db)]).with_cascade(op.cascade)
        }
        BatchOp::DropRepo(op) => Object::new(vec![
            named("database", db),
            named("repository", &op.drop_repo),
        ])
        .with_cascade(op.cascade),
        BatchOp::DropTable(op) => Object::new(vec![
            named("database", db),
            named("repository", &op.repo),
            named("table", &op.drop_table),
        ])
        .with_cascade(op.cascade),
        BatchOp::DropIndex(op) => Object::new(vec![
            named("database", db),
            named("repository", &op.repo),
            named("table", &op.table),
            named("index", &op.drop_index),
        ]),
        BatchOp::DropUser(op) => Object::new(vec![named("user", &op.drop_user)]),
        BatchOp::GrantRole(op) => {
            Object::new(vec![named("user", &op.user), named("role", &op.grant_role)])
        }
        BatchOp::RevokeRole(op) => Object::new(vec![
            named("user", &op.user),
            named("role", &op.revoke_role),
        ]),
        BatchOp::Chmod(op) => Object::new(resource_parts(&op.chmod)),
        BatchOp::Chown(op) => {
            let mut parts = resource_parts(&op.chown);
            parts.push(("owner id", op.owner.to_string()));
            Object::new(parts)
        }
        BatchOp::Chgrp(op) => {
            let mut parts = resource_parts(&op.chgrp);
            parts.push(match op.group {
                Some(id) => ("group id", id.to_string()),
                None => ("group", "none".to_owned()),
            });
            Object::new(parts)
        }
        BatchOp::CreateUser(op) => {
            let mut parts = vec![named("user", &op.create_user)];
            if let Some(database) = &op.database {
                parts.push(named("database", database));
            }
            Object::new(parts)
        }
        BatchOp::SetRetention(op) => Object::new(vec![
            named("database", db),
            named("repository", &op.repo),
            named("table", &op.set_retention),
        ]),
        BatchOp::PurgeHistory(op) => Object::new(vec![
            named("database", db),
            named("repository", &op.repo),
            named("table", &op.purge_history),
        ]),
        BatchOp::CreateGroup(op) => Object::new(vec![named("group", &op.create_group)]),
        BatchOp::DropGroup(op) => match &op.drop_group {
            GroupRef::Name { name } => Object::new(vec![named("group", name)]),
            GroupRef::Id { id } => Object::new(vec![("group id", id.to_string())]),
        },
        BatchOp::RenameGroup(op) => {
            let mut parts = match &op.rename_group {
                GroupRef::Name { name } => vec![named("group", name)],
                GroupRef::Id { id } => vec![("group id", id.to_string())],
            };
            parts.push(named("destination group", &op.to));
            Object::new(parts)
        }
        BatchOp::AddGroupMember(op) => Object::new(vec![
            match &op.add_group_member {
                GroupRef::Name { name } => named("group", name),
                GroupRef::Id { id } => ("group id", id.to_string()),
            },
            ("user id", op.user.to_string()),
        ]),
        BatchOp::RemoveGroupMember(op) => Object::new(vec![
            match &op.remove_group_member {
                GroupRef::Name { name } => named("group", name),
                GroupRef::Id { id } => ("group id", id.to_string()),
            },
            ("user id", op.user.to_string()),
        ]),
        BatchOp::CreateFunction(op) => {
            Object::new(vec![named("server-wide function", &op.create_function)])
        }
        BatchOp::CreateValidator(op) => {
            Object::new(vec![named("server-wide validator", &op.create_validator)])
        }
        BatchOp::DropFunction(op) => {
            Object::new(vec![named("server-wide function", &op.drop_function)])
        }
        BatchOp::DropValidator(op) => {
            Object::new(vec![named("server-wide validator", &op.drop_validator)])
        }
        BatchOp::DropReplicationProfile(op) => Object::new(vec![named(
            "replication profile",
            &op.drop_replication_profile,
        )]),
        BatchOp::DropPublication(op) => {
            Object::new(vec![named("publication", &op.drop_publication)])
        }
        BatchOp::DropSubscription(op) => {
            Object::new(vec![named("subscription", &op.drop_subscription)])
        }
        _ => Object::new(vec![("object", "name unavailable".to_owned())]),
    }
}

fn request_object(request: &DbRequest) -> Object {
    match request {
        DbRequest::CreateScramUser { name, .. } => Object::new(vec![("user", name.clone())]),
        DbRequest::SetSuperuser { user, on, .. } | DbRequest::SetReplicator { user, on, .. } => {
            Object::new(vec![("user", user.clone()), ("on", on.to_string())])
        }
        DbRequest::KickSessions { user, session, .. } => {
            let mut parts = vec![("user", user.clone())];
            parts.push(match session {
                Some(handle) => ("session handle", handle.to_string()),
                None => ("all sessions", String::new()),
            });
            Object::new(parts)
        }
        _ => Object::new(vec![("object", "name unavailable".to_owned())]),
    }
}

fn resource_parts(resource: &ResourceRef) -> Vec<(&'static str, String)> {
    match resource {
        ResourceRef::Database { database } => vec![("database", database.clone())],
        ResourceRef::Store {
            store: [database, repository],
        } => vec![
            ("database", database.clone()),
            ("repository", repository.clone()),
        ],
        ResourceRef::Table {
            table: [database, repository, table],
        } => vec![
            ("database", database.clone()),
            ("repository", repository.clone()),
            ("table", table.clone()),
        ],
        ResourceRef::Function { function } => vec![("function", function.clone())],
        ResourceRef::FunctionFolder { function_folder } => vec![(
            "function folder",
            function_folder
                .iter()
                .map(|segment| clip_name(segment, MAX_NAME_CHARS))
                .collect::<Vec<_>>()
                .join("/"),
        )],
        ResourceRef::FunctionNamespace { .. } => {
            vec![("function namespace", "function namespace".to_owned())]
        }
        ResourceRef::Compiler { .. } => vec![("compiler", "compiler".to_owned())],
    }
}

/// The name of an operation that needs a tag. A migration has no place for one,
/// so the server refuses it there, confirmed or not.
fn gated_in_migration(operation: &SchemaMigrationOp) -> Option<(&'static str, BatchOp)> {
    let (name, op) = match operation {
        SchemaMigrationOp::DropTable(op) => ("drop_table", BatchOp::DropTable((**op).clone())),
        SchemaMigrationOp::DropIndex(op) => ("drop_index", BatchOp::DropIndex((**op).clone())),
        SchemaMigrationOp::DropFunction(op) => {
            ("drop_function", BatchOp::DropFunction((**op).clone()))
        }
        SchemaMigrationOp::DropValidator(op) => {
            ("drop_validator", BatchOp::DropValidator((**op).clone()))
        }
        SchemaMigrationOp::CreateFunction(op) => {
            ("create_function", BatchOp::CreateFunction((**op).clone()))
        }
        SchemaMigrationOp::CreateValidator(op) => {
            ("create_validator", BatchOp::CreateValidator((**op).clone()))
        }
        SchemaMigrationOp::CreateTable(_)
        | SchemaMigrationOp::RenameTable(_)
        | SchemaMigrationOp::CreateIndex(_)
        | SchemaMigrationOp::RenameIndex(_)
        | SchemaMigrationOp::SetTableSchema(_)
        | SchemaMigrationOp::AddSchemaRule(_)
        | SchemaMigrationOp::RemoveSchemaRule(_)
        | SchemaMigrationOp::RenameFunction(_)
        | SchemaMigrationOp::CheckFunction(_)
        | SchemaMigrationOp::AlterFunction(_)
        | SchemaMigrationOp::RenameValidator(_)
        | SchemaMigrationOp::BindValidator(_)
        | SchemaMigrationOp::UnbindValidator(_) => return None,
    };
    (hmac_policy(&op) == HmacPolicy::Required).then_some((name, op))
}
