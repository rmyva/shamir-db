//! Pinned migration dictionaries built from the LIVE repository dictionary
//! (field-id wire §11, "Migration application_schema (BatchOp 80)"): the
//! canonical semantic checksum is computed and verified at the isolated
//! migration boundary with each operation's pinned dictionary; the persisted
//! catalogue/journal values are unchanged.

use std::collections::BTreeSet;

use shamir_query_types::admin::types::schema_migration::canonical::{
    MigrationDictionaries, PinnedFieldDictionary,
};
use shamir_query_types::admin::types::schema_migration::{SchemaMigrationBody, SchemaMigrationOp};
use shamir_query_types::read::FieldId;

use crate::engine::repo::RepoInstance;
use crate::ShamirDb;

/// The repos the five field-path DDL ops of `body` pin, deduplicated and
/// ordered; the other admitted ops carry no dictionary-addressed fields.
pub(in crate::shamir_db::execute) fn body_repos(body: &SchemaMigrationBody) -> Vec<String> {
    bodies_repos(std::iter::once(body))
}

/// Union of [`body_repos`] over several bodies (one plan request carries a
/// whole migration set; one pin set must cover every submission).
pub(in crate::shamir_db::execute) fn bodies_repos<'a>(
    bodies: impl IntoIterator<Item = &'a SchemaMigrationBody>,
) -> Vec<String> {
    let mut repos: BTreeSet<&str> = BTreeSet::new();
    for body in bodies {
        for operation in &body.operations {
            collect_op_repo(operation, &mut repos);
        }
    }
    repos.into_iter().map(str::to_owned).collect()
}

/// Pin each repo's WHOLE live reverse dictionary (id → spelling): pinning
/// every published id is always sufficient and simpler than walking each
/// operation's field paths. A repo that does not exist yet (or whose
/// interner is not readable here) pins EMPTY, so it fails closed through the
/// typed dictionary refusal or its own stable admission code (step 9).
pub(in crate::shamir_db::execute) async fn live_dictionaries(
    shamir: &ShamirDb,
    db_name: &str,
    repos: &[String],
) -> MigrationDictionaries {
    let mut dictionaries = MigrationDictionaries::new();
    for repo in repos {
        let pinned = match shamir.get_db(db_name).and_then(|db| db.get_repo(repo)) {
            Some(repo_instance) => pinned_repo_dictionary(&repo_instance).await,
            None => PinnedFieldDictionary::new(),
        };
        dictionaries.pin(repo.clone(), pinned);
    }
    dictionaries
}

/// Pinned dictionary for the repos of one submitted body.
pub(in crate::shamir_db::execute) async fn body_dictionaries(
    shamir: &ShamirDb,
    db_name: &str,
    body: &SchemaMigrationBody,
) -> MigrationDictionaries {
    live_dictionaries(shamir, db_name, &body_repos(body)).await
}

/// Union of [`body_repos`] over a whole submitted migration set.
pub(in crate::shamir_db::execute) fn submissions_repos(
    submissions: &[shamir_query_types::admin::types::schema_migration::SchemaMigrationSubmission],
) -> Vec<String> {
    let mut repos = BTreeSet::new();
    for submission in submissions {
        for operation in &submission.operations {
            collect_op_repo(operation, &mut repos);
        }
    }
    repos.into_iter().map(str::to_owned).collect()
}

fn collect_op_repo<'a>(operation: &'a SchemaMigrationOp, repos: &mut BTreeSet<&'a str>) {
    match operation {
        SchemaMigrationOp::CreateTable(op) => {
            repos.insert(op.repo.as_str());
        }
        SchemaMigrationOp::CreateIndex(op) => {
            repos.insert(op.repo.as_str());
        }
        SchemaMigrationOp::SetTableSchema(op) => {
            repos.insert(op.repo.as_str());
        }
        SchemaMigrationOp::AddSchemaRule(op) => {
            repos.insert(op.repo.as_str());
        }
        SchemaMigrationOp::RemoveSchemaRule(op) => {
            repos.insert(op.repo.as_str());
        }
        _ => {}
    }
}

async fn pinned_repo_dictionary(repo_instance: &RepoInstance) -> PinnedFieldDictionary {
    let mut pinned = PinnedFieldDictionary::new();
    let Ok(manager) = repo_instance.repo_interner().await else {
        return pinned;
    };
    let Ok(interner) = manager.get().await else {
        return pinned;
    };
    let snapshot = interner.reverse_snapshot();
    for (id, slot) in snapshot.iter().enumerate() {
        let Some(name) = slot.get() else {
            continue;
        };
        let Some(field_id) = FieldId::new(id as u64) else {
            continue;
        };
        if pinned.insert(field_id, name).is_err() {
            return PinnedFieldDictionary::new();
        }
    }
    pinned
}
