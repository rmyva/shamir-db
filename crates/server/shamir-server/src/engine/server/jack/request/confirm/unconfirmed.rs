//! What a request leaves unconfirmed. The server has a code for it and names no
//! operation; its texts are for its own log.

use shamir_query_named::server::{NamedOperation, NamedRequest};
use shamir_query_types::admin::types::schema_migration::{
    SchemaMigrationAdminOp, SchemaMigrationOp, SchemaMigrationSubmission,
};
use shamir_query_types::batch::{BatchOp, BatchRequest};
use shamir_query_types::hmac::{hmac_policy, supplied_hmac, HmacPolicy};
use shamir_query_types::wire::{DbRequest, WireFaultCode};

use super::super::kinds::operation;
use crate::engine::server::jack::reply::{escaped_len, Refusal};

/// Operations of each kind that are named; the others are counted.
const MAX_NAMED: usize = 16;

/// Bytes of a place that are shown, and those where they do not fit.
const MAX_PLACE_BYTES: usize = 160;
const SHORT_PLACE_BYTES: usize = 40;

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
    named: Vec<NamedOperation>,
    count: usize,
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
            DbRequest::Execute { batch, .. } | DbRequest::TxExecute { batch, .. } => {
                found.add_batch(named, batch, &mut Vec::new());
            }
            DbRequest::CreateScramUser { hmac: None, .. }
            | DbRequest::SetSuperuser { hmac: None, .. }
            | DbRequest::SetReplicator { hmac: None, .. }
            | DbRequest::KickSessions { hmac: None, .. }
                if superuser =>
            {
                found.bare.add(|| NamedOperation {
                    path: "$".to_owned(),
                    op: operation(draft),
                });
            }
            _ => {}
        }
        (found.bare.count + found.in_migration.count > 0).then_some(found)
    }

    /// Operations nest at most as deep as the decoder allows.
    fn add_batch(&mut self, named: &NamedRequest, batch: &BatchRequest, slots: &mut Vec<u64>) {
        for (slot, entry) in &batch.queries {
            slots.push(slot.0);
            match &entry.op {
                BatchOp::Batch(sub) => self.add_batch(named, &sub.batch, slots),
                BatchOp::ForEach(each) => self.add_batch(named, &each.batch, slots),
                BatchOp::ApplicationSchema(migration) => {
                    self.add_migration(named, migration, slots);
                }
                op if hmac_policy(op) == HmacPolicy::Required && supplied_hmac(op).is_none() => {
                    self.bare.add(|| operation_at(named, slots));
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
            if let Some(op) = gated_in_migration(operation) {
                self.in_migration.add(|| {
                    let mut place = operation_at(named, slots).path;
                    place.push_str(&format!(".payload.{member}.operations[{index}]"));
                    NamedOperation { path: place, op }
                });
            }
        }
    }

    /// The refusal that says what to do for each of them, in at most
    /// `reply_bytes`.
    pub(in crate::engine::server::jack) fn refusal(&self, reply_bytes: usize) -> Refusal {
        let limit = reply_bytes.min(MAX_BYTES);
        let room = Refusal::message_bytes(limit);
        let text = (1..=MAX_NAMED)
            .rev()
            .map(|shown| self.text(shown, MAX_PLACE_BYTES))
            .find(|text| escaped_len(text) <= room)
            // With short places one of each kind fits into every limit.
            .unwrap_or_else(|| self.text(1, SHORT_PLACE_BYTES));
        Refusal::not_run(WireFaultCode::HmacRequired, text).up_to(limit)
    }

    /// `shown` operations of each kind by their places, and how many there are
    /// beside them: what helps the one kind does not help the other.
    fn text(&self, shown: usize, place_bytes: usize) -> String {
        let mut steps = Vec::new();
        if let Some(list) = self.bare.list(shown, place_bytes) {
            steps.push(format!("add \"hmac\": \"confirm\" to {list}"));
        }
        if let Some(list) = self.in_migration.list(shown, place_bytes) {
            steps.push(format!(
                "a migration cannot hold what has to be confirmed, so send it in a batch of its \
                 own with \"hmac\": \"confirm\": {list}"
            ));
        }
        format!("not confirmed: {}", steps.join("; "))
    }
}

impl Found {
    fn add(&mut self, operation: impl FnOnce() -> NamedOperation) {
        self.count += 1;
        if self.named.len() < MAX_NAMED {
            self.named.push(operation());
        }
    }

    fn list(&self, shown: usize, place_bytes: usize) -> Option<String> {
        let place = |one: &NamedOperation| {
            let place = end_of(&one.path, place_bytes);
            format!("{} at {place}", one.op)
        };
        let shown: Vec<String> = self.named.iter().take(shown).map(place).collect();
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

fn operation_at(named: &NamedRequest, slots: &[u64]) -> NamedOperation {
    // The text and the draft are one request, so each slot has its alias.
    named.operation(slots).unwrap_or_else(|| NamedOperation {
        path: "$".to_owned(),
        op: "an operation",
    })
}

/// The name of an operation that needs a tag. A migration has no place for one,
/// so the server refuses it there, confirmed or not.
fn gated_in_migration(operation: &SchemaMigrationOp) -> Option<&'static str> {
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
    (hmac_policy(&op) == HmacPolicy::Required).then_some(name)
}
