//! What the builders of a row share, and all of them together.

use std::rc::Rc;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::FieldResolver;
use shamir_query_builder::Query;
use shamir_query_types::batch::BatchOp;

use super::{admin, catalogue, reads, roots, writes};
use crate::json::Json;
use crate::tests::requests::offline::support::rows;
use crate::tests::vectors_tests::render;
use crate::{NamedReply, Offline, OfflineNames, OfflineRequest, QueryValue};

/// Rows by their names in the corpus.
pub(super) type Rows = Vec<(&'static str, OfflineRequest)>;

/// Rows that no builder makes, and why.
pub(in crate::tests::requests::offline) const CANNOT: [(&str, &str); 4] = [
    (
        "read fts with a limit",
        "`filter::fts` has no `limit`; every other member of the row is in `read fts`",
    ),
    (
        "insert into another repository",
        "`Insert::returning_fields` takes names, and the row returns the record id as well",
    ),
    (
        "create_repo",
        "`ddl::create_repo` has no `path` on purpose: the server refuses one",
    ),
    (
        "subscribe with a reaction",
        "`Subscribe::deliver_batch` takes a numeric body, whose aliases are lost; the named \
         interface refuses subscriptions anyway",
    ),
];

/// Every request the builders make of the corpus.
pub(in crate::tests::requests::offline) fn built(corpus: &Json) -> Vec<(&str, OfflineRequest)> {
    let app = &App::new();
    let mut built: Vec<(&str, OfflineRequest)> = Vec::new();
    built.extend(catalogue::rows(app));
    built.extend(admin::rows(app));
    built.extend(reads::rows(app));
    built.extend(writes::rows(app));
    built.extend(roots::rows(app));
    // Rows of one value differ in nothing else, so the value is taken from them.
    for (name, row) in rows(corpus, "request") {
        if built.iter().any(|(known, _)| *known == name) {
            continue;
        }
        let queries = row
            .get("named")
            .and_then(|named| named.get("batch")?.get("queries"));
        if let Some(entry) = queries.and_then(|queries| queries.get("a")) {
            let request = reads::of_value(app, entry).or_else(|| writes::of_value(app, entry));
            built.extend(request.map(|request| (name, request)));
        }
    }
    built
}

/// The exact value of the JSON of a row, by its tags.
pub(super) fn exact(json: &Json) -> QueryValue {
    let reply = format!(r#"{{"kind": "value", "value": {}}}"#, render(json));
    let reply = NamedReply::parse(&reply).unwrap_or_else(|error| panic!("{error}\n{reply}"));
    reply.get("value").unwrap().clone()
}

/// One dictionary with the two repositories of the corpus.
pub(in crate::tests::requests::offline) struct App {
    pub(in crate::tests::requests::offline) names: OfflineNames,
    pub(in crate::tests::requests::offline) main: Rc<dyn FieldResolver>,
    pub(in crate::tests::requests::offline) second: Rc<dyn FieldResolver>,
}

impl App {
    pub(in crate::tests::requests::offline) fn new() -> Self {
        let names = OfflineNames::new();
        Self {
            main: names.repo("main"),
            second: names.repo("second"),
            names,
        }
    }

    /// An empty batch with the options every row has: of the TypeScript client
    /// only what is marked comes back.
    pub(in crate::tests::requests::offline) fn batch(&self) -> Batch<Offline> {
        let mut batch = self.names.batch();
        batch.id(1).return_flagged();
        batch
    }

    pub(in crate::tests::requests::offline) fn users(&self) -> Query {
        Query::from("users").with_scope(self.main.clone())
    }

    /// The batch that `fill` makes, on the database of the corpus.
    pub(in crate::tests::requests::offline) fn with(
        &self,
        fill: impl FnOnce(&mut Batch<Offline>),
    ) -> OfflineRequest {
        let mut batch = self.batch();
        fill(&mut batch);
        OfflineRequest::execute("app", batch).unwrap()
    }

    /// One operation without field names.
    pub(super) fn op(&self, op: BatchOp) -> OfflineRequest {
        self.with(|batch| {
            batch.op("a", op);
        })
    }

    /// One read.
    pub(in crate::tests::requests::offline) fn read(&self, query: Query) -> OfflineRequest {
        self.with(|batch| {
            batch.try_query("a", query).unwrap();
        })
    }
}
