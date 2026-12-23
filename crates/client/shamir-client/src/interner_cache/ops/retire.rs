//! Dictionaries a batch's own DDL retires: whatever is cached under a dropped,
//! renamed or newly created repository or database name must not be reused.

use shamir_collections::TMap;
use shamir_query_types::batch::{BatchOp, BatchRequest, QueryEntry};
use shamir_query_types::read::OpSlot;
use shamir_query_types::wire::DbRequest;

use crate::Client;

/// `(database, repository)`; `None` = every repository of the database.
pub(crate) type RetiredDictionaries = Vec<(String, Option<String>)>;

/// [`retired_dictionaries`] of the batch `request` carries, if any.
pub(crate) fn retired_by(request: &DbRequest) -> RetiredDictionaries {
    match request {
        DbRequest::Execute { db, batch, .. } | DbRequest::TxExecute { db, batch, .. } => {
            retired_dictionaries(db, batch)
        }
        _ => Vec::new(),
    }
}

pub(crate) fn retired_dictionaries(db: &str, batch: &BatchRequest) -> RetiredDictionaries {
    let mut out = Vec::new();
    collect(db, &batch.queries, &mut out);
    out
}

fn collect(db: &str, queries: &TMap<OpSlot, QueryEntry>, out: &mut RetiredDictionaries) {
    let repo = |name: &str| (db.to_owned(), Some(name.to_owned()));
    let database = |name: &str| (name.to_owned(), None);
    for entry in queries.values() {
        match &entry.op {
            BatchOp::CreateDb(op) => out.push(database(&op.create_db)),
            BatchOp::DropDb(op) => out.push(database(&op.drop_db)),
            BatchOp::RenameDb(op) => {
                out.push(database(&op.rename_db));
                out.push(database(&op.to));
            }
            BatchOp::CreateRepo(op) => out.push(repo(&op.create_repo)),
            BatchOp::DropRepo(op) => out.push(repo(&op.drop_repo)),
            BatchOp::RenameRepo(op) => {
                out.push(repo(&op.rename_repo));
                out.push(repo(&op.to));
            }
            BatchOp::Batch(sub) => collect(db, &sub.batch.queries, out),
            BatchOp::ForEach(for_each) => collect(db, &for_each.batch.queries, out),
            _ => {}
        }
    }
}

impl Client {
    pub(crate) fn forget_retired(&self, retired: &[(String, Option<String>)]) {
        for (db, repo) in retired {
            match repo {
                Some(repo) => self.forget_dictionary(db, repo),
                None => self.forget_database(db),
            }
        }
    }
}
