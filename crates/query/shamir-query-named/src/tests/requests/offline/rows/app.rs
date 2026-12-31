//! What the builders of a row share, and all of them together.

use std::rc::Rc;

use shamir_query_builder::batch::offline::{BatchKind, Numeric};
use shamir_query_builder::batch::Batch;
use shamir_query_builder::cursor::create_cursor;
use shamir_query_builder::dict::{Detached, FieldResolver};
use shamir_query_builder::{Query, RepoDictionaryScope};
use shamir_query_types::batch::{BatchOp, BatchRequest};
use shamir_query_types::wire::DbRequest;

use super::{admin, catalogue, reads, roots, writes};
use crate::json::Json;
use crate::tests::requests::offline::support::rows;
use crate::tests::vectors_tests::{dictionary_of, render, text, unhex};
use crate::{NamedReply, Offline, OfflineNames, OfflineRequest, QueryValue, UNSIGNED};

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

/// The kind of batch a row is built as: one function builds it for both.
pub(in crate::tests::requests::offline) trait Way:
    BatchKind
{
    /// What a builder gets where it wants a tag.
    const TAG: &'static str;
    /// What a program has beside its scopes.
    type Names;
    type Request;

    fn batch(names: &Self::Names) -> Batch<Self>;

    /// A batch as a part of another one.
    fn body(batch: Batch<Self>) -> Self::Body;

    fn execute(batch: Batch<Self>) -> Self::Request;

    fn tx_execute(batch: Batch<Self>) -> Self::Request;

    fn cursor(names: &Self::Names, query: Query) -> Self::Request;

    /// A step of a migration, which has no place for a tag.
    fn step(op: BatchOp) -> BatchOp;
}

impl Way for Offline {
    const TAG: &'static str = UNSIGNED;
    type Names = OfflineNames;
    type Request = OfflineRequest;

    fn batch(names: &OfflineNames) -> Batch<Offline> {
        names.batch()
    }

    fn body(batch: Batch<Offline>) -> Batch<Offline> {
        batch
    }

    fn execute(batch: Batch<Offline>) -> OfflineRequest {
        OfflineRequest::execute("app", batch).unwrap()
    }

    fn tx_execute(batch: Batch<Offline>) -> OfflineRequest {
        OfflineRequest::tx_execute("app", u64::MAX, batch).unwrap()
    }

    fn cursor(names: &OfflineNames, query: Query) -> OfflineRequest {
        OfflineRequest::create_cursor("app", names, query, 25).unwrap()
    }

    /// The writer leaves the tag out.
    fn step(op: BatchOp) -> BatchOp {
        op
    }
}

/// As a program with a server does it. Its tag is the word of the named form.
impl Way for Numeric {
    const TAG: &'static str = "confirm";
    type Names = ();
    type Request = DbRequest;

    fn batch(_: &()) -> Batch<Numeric> {
        Batch::new()
    }

    fn body(batch: Batch<Numeric>) -> BatchRequest {
        batch.try_build().unwrap()
    }

    fn execute(batch: Batch<Numeric>) -> DbRequest {
        DbRequest::Execute {
            query_version: 5,
            db: "app".to_owned(),
            batch: batch.try_build().unwrap(),
        }
    }

    fn tx_execute(batch: Batch<Numeric>) -> DbRequest {
        DbRequest::TxExecute {
            query_version: 5,
            db: "app".to_owned(),
            tx_handle: u64::MAX,
            batch: batch.try_build().unwrap(),
        }
    }

    fn cursor(_: &(), query: Query) -> DbRequest {
        let scope = query.scope();
        let table = scope.scope_tables().remove(0);
        let query = query.with_scope(Rc::new(Detached(scope))).build().unwrap();
        let incarnation = table.incarnation.try_into().unwrap();
        create_cursor("app", query, 25, &table.repo, incarnation)
    }

    fn step(mut op: BatchOp) -> BatchOp {
        match &mut op {
            BatchOp::DropTable(op) => op.hmac = None,
            BatchOp::DropIndex(op) => op.hmac = None,
            BatchOp::DropFunction(op) => op.hmac = None,
            BatchOp::DropValidator(op) => op.hmac = None,
            _ => {}
        }
        op
    }
}

/// Rows by their names in the corpus.
pub(in crate::tests::requests::offline) type Rows<W = Offline> =
    Vec<(&'static str, <W as Way>::Request)>;

/// Every request of the corpus that a batch or a read is in, but those with
/// names nobody has written.
pub(in crate::tests::requests::offline) fn built<'c, W: Way>(
    corpus: &'c Json,
    app: &App<W>,
) -> Vec<(&'c str, W::Request)> {
    let mut built: Vec<(&str, W::Request)> = Vec::new();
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

/// The rest of the corpus.
pub(in crate::tests::requests::offline) fn offline_only(app: &App) -> Rows {
    let mut rows = roots::without_names();
    rows.extend(reads::unknown_names(app));
    rows
}

/// Requests the corpus does not have yet.
pub(in crate::tests::requests::offline) fn more<W: Way>(app: &App<W>) -> Rows<W> {
    let mut rows = catalogue::more(app);
    rows.extend(admin::more(app));
    rows.extend(reads::more(app));
    rows.extend(writes::more(app));
    rows
}

/// The exact value of the JSON of a row, by its tags.
pub(super) fn exact(json: &Json) -> QueryValue {
    let reply = format!(r#"{{"kind": "value", "value": {}}}"#, render(json));
    let reply = NamedReply::parse(&reply).unwrap_or_else(|error| panic!("{error}\n{reply}"));
    reply.get("value").unwrap().clone()
}

/// A program and its dictionaries of the two repositories of the corpus.
pub(in crate::tests::requests::offline) struct App<W: Way = Offline> {
    pub(in crate::tests::requests::offline) names: W::Names,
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
}

impl App<Numeric> {
    /// With the ids of the corpus.
    pub(in crate::tests::requests::offline) fn connected(corpus: &Json) -> Self {
        let dictionary = dictionary_of(&Json::Null, corpus);
        let scope = |repo: &str| -> Rc<dyn FieldResolver> {
            let entry = dictionary.get(repo).unwrap();
            let incarnation = unhex(text(entry, "incarnation").unwrap());
            let fields = entry.get("fields").and_then(Json::members).unwrap();
            let fields = fields.iter();
            let fields = fields.map(|(id, name)| (id.parse().unwrap(), name.as_str().unwrap()));
            let fields: Vec<(u64, &str)> = fields.collect();
            let incarnation = incarnation.try_into().unwrap();
            Rc::new(RepoDictionaryScope::from_entries(repo, incarnation, &fields).unwrap())
        };
        Self {
            names: (),
            main: scope("main"),
            second: scope("second"),
        }
    }
}

impl<W: Way> App<W> {
    /// An empty batch with the options every row has: of the TypeScript client
    /// only what is marked comes back.
    pub(in crate::tests::requests::offline) fn batch(&self) -> Batch<W> {
        let mut batch = W::batch(&self.names);
        batch.id(1).return_flagged();
        batch
    }

    pub(in crate::tests::requests::offline) fn users(&self) -> Query {
        Query::from("users").with_scope(self.main.clone())
    }

    /// The batch that `fill` makes, on the database of the corpus.
    pub(in crate::tests::requests::offline) fn with(
        &self,
        fill: impl FnOnce(&mut Batch<W>),
    ) -> W::Request {
        let mut batch = self.batch();
        fill(&mut batch);
        W::execute(batch)
    }

    /// One operation without field names.
    pub(super) fn op(&self, op: BatchOp) -> W::Request {
        self.with(|batch| {
            batch.op("a", op);
        })
    }

    /// One read.
    pub(in crate::tests::requests::offline) fn read(&self, query: Query) -> W::Request {
        self.with(|batch| {
            batch.try_query("a", query).unwrap();
        })
    }
}
