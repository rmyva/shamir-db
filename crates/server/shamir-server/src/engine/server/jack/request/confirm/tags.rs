//! The confirmation of destructive operations. A caller over mcp-jack does not
//! know the session the tag is made from, so it writes the word `confirm` and
//! the listener makes the tag. The tag never was a secret, only a sign that the
//! operation is meant.

use shamir_query_types::admin::types::schema_migration::{
    SchemaMigrationAdminOp, SchemaMigrationOp, SchemaMigrationSubmission,
};
use shamir_query_types::batch::BatchOp;
use shamir_query_types::hmac::{
    canonical_db_request, compute_tag_hex, hmac_policy, sign_batch_op, supplied_hmac, HmacPolicy,
};
use shamir_query_types::wire::{DbRequest, WireFaultCode};

use crate::engine::server::jack::reply::Refusal;

/// What a caller writes in `hmac`.
const CONFIRM: &str = "confirm";

/// Replace the word by the tag of the session with `key`, everywhere the server
/// asks for a tag, and take it away elsewhere. Anything but the word is refused.
pub(in crate::engine::server::jack) fn confirm(
    request: &mut DbRequest,
    key: &[u8; 32],
) -> Result<(), Refusal> {
    match request {
        DbRequest::Execute { db, batch, .. } | DbRequest::TxExecute { db, batch, .. } => {
            for entry in batch.queries.values_mut() {
                confirm_operation(&mut entry.op, db, key)?;
            }
            Ok(())
        }
        DbRequest::CreateScramUser { hmac, .. }
        | DbRequest::SetSuperuser { hmac, .. }
        | DbRequest::SetReplicator { hmac, .. }
        | DbRequest::KickSessions { hmac, .. } => {
            if !take_word(hmac)? {
                return Ok(());
            }
            let canonical = canonical_db_request(request).map_err(|_| unsignable())?;
            let tag = compute_tag_hex(key, &canonical);
            if let DbRequest::CreateScramUser { hmac, .. }
            | DbRequest::SetSuperuser { hmac, .. }
            | DbRequest::SetReplicator { hmac, .. }
            | DbRequest::KickSessions { hmac, .. } = request
            {
                *hmac = Some(tag);
            }
            Ok(())
        }
        // No other request has the member.
        _ => Ok(()),
    }
}

/// Operations nest at most as deep as the decoder allows.
fn confirm_operation(op: &mut BatchOp, db: &str, key: &[u8; 32]) -> Result<(), Refusal> {
    let body = match op {
        BatchOp::Batch(sub) => Some(&mut sub.batch),
        BatchOp::ForEach(each) => Some(&mut each.batch),
        _ => None,
    };
    if let Some(body) = body {
        for entry in body.queries.values_mut() {
            confirm_operation(&mut entry.op, db, key)?;
        }
        return Ok(());
    }
    if let BatchOp::ApplicationSchema(migration) = op {
        return unconfirmed_migration(migration);
    }
    match supplied_hmac(op) {
        None => return Ok(()),
        Some(CONFIRM) => {}
        Some(_) => return Err(not_the_word()),
    }
    if hmac_policy(op) == HmacPolicy::Required {
        return sign_batch_op(key, db, op).map_err(|_| unsignable());
    }
    // Only these two have the member and may do without a tag.
    match op {
        BatchOp::CreateFunction(op) => op.hmac = None,
        BatchOp::CreateValidator(op) => op.hmac = None,
        _ => {}
    }
    Ok(())
}

/// A migration takes no tag: the server refuses a gated operation in it.
fn unconfirmed_migration(migration: &mut SchemaMigrationAdminOp) -> Result<(), Refusal> {
    let submissions: &mut [SchemaMigrationSubmission] = match migration {
        SchemaMigrationAdminOp::ApplicationSchemaStatus(_) => &mut [],
        SchemaMigrationAdminOp::ApplicationSchemaPlan(plan) => &mut plan.migrations,
        SchemaMigrationAdminOp::ApplyApplicationSchemaMigration(apply) => {
            std::slice::from_mut(&mut apply.migration)
        }
    };
    for submission in submissions {
        for operation in &mut submission.operations {
            let hmac = match operation {
                SchemaMigrationOp::DropTable(op) => &mut op.hmac,
                SchemaMigrationOp::DropIndex(op) => &mut op.hmac,
                SchemaMigrationOp::DropFunction(op) => &mut op.hmac,
                SchemaMigrationOp::DropValidator(op) => &mut op.hmac,
                SchemaMigrationOp::CreateFunction(op) => &mut op.hmac,
                SchemaMigrationOp::CreateValidator(op) => &mut op.hmac,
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
                | SchemaMigrationOp::UnbindValidator(_) => continue,
            };
            take_word(hmac)?;
        }
    }
    Ok(())
}

/// Leave the member empty and tell whether it held the word.
fn take_word(hmac: &mut Option<String>) -> Result<bool, Refusal> {
    match hmac.take() {
        None => Ok(false),
        Some(word) if word == CONFIRM => Ok(true),
        Some(_) => Err(not_the_word()),
    }
}

fn not_the_word() -> Refusal {
    Refusal::not_run(
        WireFaultCode::HmacMismatch,
        "over mcp-jack `hmac` is the word \"confirm\", which confirms the operation, or it is left \
         out: the server makes the tag itself",
    )
}

fn unsignable() -> Refusal {
    Refusal::not_run(
        WireFaultCode::HmacRequired,
        "the operation has no form that could be confirmed",
    )
}
