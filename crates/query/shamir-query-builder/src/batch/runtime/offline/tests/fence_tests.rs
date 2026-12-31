//! No id of an offline dictionary gets into a numeric request, and none of a
//! server's dictionary into an offline one. The first fence needs no test: a
//! `Batch<Offline>` and an `OfflineRequest` have no method that gives a request.

use std::rc::Rc;

use shamir_query_types::read::FieldId;

use crate::batch::offline::{OfflineNames, OfflineRequest};
use crate::batch::{Batch, BuildError};
use crate::ddl::{create_index, field};
use crate::dict::{Detached, DictError, FieldResolver};
use crate::query::QueryBuildError;
use crate::write::{delete, doc, insert, update, BuilderError, RepoDictionaryScope};
use crate::{ddl, filter, select, val, Query};

fn server_scope() -> Rc<dyn FieldResolver> {
    let pairs = [("age".to_owned(), FieldId::new(1).unwrap())];
    Rc::new(RepoDictionaryScope::from_pairs("main", [7; 16], pairs).unwrap())
}

fn is_foreign(error: &BuildError) -> bool {
    matches!(error, BuildError::ForeignNames { repo } if repo == "main")
}

fn assert_not_sent(what: &str, batch: Batch) {
    let refused = batch.to_msgpack().unwrap_err();
    let is_fenced = match &refused {
        BuildError::SerializationFailed { reason, .. } => {
            reason.contains("a program without a server")
        }
        error => is_foreign(error),
    };
    assert!(is_fenced, "{what}: {refused}");
}

#[test]
fn a_bare_value_is_not_built_in_an_offline_scope() {
    let main = OfflineNames::new().repo("main");
    let query = Query::from("users").with_scope(main.clone());
    let dropped = DictError::ScopeWouldBeDropped;
    assert_eq!(
        query.build(),
        Err(QueryBuildError::Dictionary(dropped.clone()))
    );
    let row = || insert("users").row(doc().set("age", 1).unwrap());
    assert_eq!(
        row().build(&main).unwrap_err(),
        BuilderError::Dictionary(dropped)
    );
    // A caller that takes the declaration off gets no bytes either.
    let refused = row().build(&Detached(&main)).unwrap_err();
    assert!(
        matches!(refused, BuilderError::RecordEncode(_)),
        "{refused}"
    );
}

#[test]
fn a_numeric_batch_takes_no_offline_scope() {
    let main = OfflineNames::new().repo("main");
    let mut batch = Batch::new();
    let query = Query::from("users").with_scope(main.clone());
    batch.try_query("a", query).unwrap();
    assert!(is_foreign(&batch.try_build().unwrap_err()));

    let mut batch = Batch::new();
    let change = update("users").scoped(main.clone());
    let change = change.set(doc().set("age", 2).unwrap());
    batch.try_update("a", change).unwrap();
    assert!(is_foreign(&batch.try_into_request().unwrap_err()));

    let mut batch = Batch::new();
    let row = insert("users").row(doc().set("age", 1).unwrap());
    let refused = batch.try_insert("a", row, &main).unwrap_err();
    assert!(
        matches!(refused, BuilderError::RecordEncode(_)),
        "{refused}"
    );

    let mut batch = Batch::new();
    let index = create_index("by_age", "users").field("age");
    batch.try_create_index("a", index, &main).unwrap();
    assert_not_sent("an index", batch);

    let mut batch = Batch::new();
    batch.scope_auto(&main);
    assert!(is_foreign(&batch.try_build().unwrap_err()));
}

/// Parts of an operation do not say where their field ids are from, so the types
/// let them into any batch. The codec does not.
#[test]
fn a_part_with_an_offline_id_cannot_be_sent() {
    let names = OfflineNames::new();
    let main = names.repo("main");
    let other = server_scope();
    let is_adult = || filter::gte(&main, "age", 18).unwrap();
    let users = || Query::from("users").with_scope(other.clone());

    let mut batch = Batch::new();
    batch.try_query("a", users().where_(is_adult())).unwrap();
    assert_not_sent("a condition", batch);

    let mut batch = Batch::new();
    let age = select::field(&main, "age").unwrap();
    batch.try_query("a", users().select([age])).unwrap();
    assert_not_sent("a column", batch);

    let mut batch = Batch::new();
    let guarded = delete("users").where_(filter::not(is_adult()));
    batch
        .try_delete("a", guarded.scoped(other.clone()))
        .unwrap();
    assert_not_sent("a deletion", batch);

    let mut batch = Batch::new();
    let copied = doc().set("age", val::func("abs", [val::col(&main, "age").unwrap()]));
    let change = update("users").scoped(other).set(copied.unwrap());
    batch.try_update("a", change).unwrap();
    assert_not_sent("an expression", batch);

    let mut batch = Batch::new();
    let rule = field(["age"]).int().build(&*main).unwrap();
    batch.create_table("a", ddl::create_table("users").schema([rule]));
    assert_not_sent("a rule", batch);
}

#[test]
fn an_offline_batch_takes_no_scope_of_a_server() {
    let names = OfflineNames::new();
    let mut batch = names.batch();
    let query = Query::from("users").with_scope(server_scope());
    batch.try_query("a", query).unwrap();
    let refused = OfflineRequest::execute("shop", batch).unwrap_err();
    assert!(is_foreign(&refused), "{refused}");
}
