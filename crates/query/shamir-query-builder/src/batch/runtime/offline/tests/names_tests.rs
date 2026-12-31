//! What an offline request keeps beside its numbers.

use shamir_query_types::wire::DbRequest;

use crate::batch::offline::{BodyNames, OfflineNames, OfflineRequest};
use crate::batch::{Batch, BuildError};
use crate::write::{doc, insert};
use crate::{select, val, Query};

#[test]
fn a_name_has_one_id_in_its_repository_and_no_other() {
    let names = OfflineNames::new();
    let (main, archive) = (names.repo("main"), names.repo("archive"));
    let id = main.field("age").unwrap();
    assert!(id.is_local());
    assert_eq!(names.repo("main").field("age").unwrap(), id);
    assert_eq!(names.clone().repo("main").field("age").unwrap(), id);
    let others = [
        main.field("Age").unwrap(),
        archive.field("age").unwrap(),
        OfflineNames::new().repo("main").field("age").unwrap(),
    ];
    assert!(!others.contains(&id), "{others:?}");
}

fn names_of(request: OfflineRequest) -> BodyNames {
    let draft = request.into_draft().unwrap();
    draft.names().body.clone().unwrap()
}

#[test]
fn aliases_and_labels_are_kept_at_every_depth() {
    let names = OfflineNames::new();
    let main = names.repo("main");
    let users = || Query::from("users").with_scope(main.clone());

    let mut inner = names.batch();
    inner.name("inner").try_query("all", users()).unwrap();
    let mut outer = names.batch();
    let columns = [
        select::named("who", "name"),
        select::unnamed(select::count_all(0)),
    ];
    outer
        .try_query_silent("columns", users().select(columns))
        .unwrap();
    outer.for_each("loop", vec![1_i64, 2], 0, inner);

    let body = names_of(OfflineRequest::execute("shop", outer).unwrap());
    let aliases: Vec<&str> = body.entries.iter().map(|e| e.alias.as_str()).collect();
    assert_eq!(aliases, ["columns", "loop"]);
    assert_eq!(
        body.entries[0].labels,
        Some(vec![Some("who".to_owned()), None])
    );
    let nested = body.entries[1].body.as_ref().unwrap();
    assert_eq!(nested.name.as_deref(), Some("inner"));
    assert_eq!(nested.entries[0].alias, "all");
    assert_eq!(nested.entries[0].labels, Some(Vec::new()));
}

#[test]
fn the_fields_of_a_draft_have_their_repository() {
    let names = OfflineNames::new();
    let id = names.repo("archive").field("age").unwrap();
    let request = OfflineRequest::execute("shop", names.batch()).unwrap();
    let draft = request.into_draft().unwrap();
    let (repo, name) = draft.field(id.get()).unwrap();
    assert_eq!((&*repo, &*name), ("archive", "age"));
    assert_eq!(draft.field(1), None);
}

/// Rows are encoded by the builder and read again by its checks.
#[test]
fn a_row_goes_through_the_checks_of_every_batch() {
    let names = OfflineNames::new();
    let main = names.repo("main");
    let mut batch = names.batch();
    let row = doc().set("age", val::qref_all(7)).unwrap();
    batch
        .try_insert("a", insert("users").row(row), &main)
        .unwrap();
    let error = OfflineRequest::execute("shop", batch).unwrap_err();
    assert!(
        matches!(&error, BuildError::UnknownAlias { referenced_by, .. } if referenced_by == "a"),
        "{error}"
    );
}

#[test]
fn a_mistake_in_a_nested_body_is_told_by_the_outer_batch() {
    let names = OfflineNames::new();
    let users = || Query::from("users");
    let mut inner = names.batch();
    inner.try_query("twice", users()).unwrap();
    inner.try_query("twice", users()).unwrap();
    let mut outer = names.batch();
    outer.sub_batch_no_bind("nested", inner);
    let error = OfflineRequest::tx_execute("shop", 7, outer).unwrap_err();
    assert_eq!(
        error,
        BuildError::DuplicateAlias {
            alias: "twice".to_owned()
        }
    );
}

#[test]
fn other_requests_convert() {
    let draft = OfflineRequest::from(DbRequest::Ping).into_draft().unwrap();
    assert_eq!(draft.wire(), [0]);
    assert!(draft.names().body.is_none());
}

/// The kind of a batch is known from the batch: a call names no kind.
#[test]
fn a_method_with_a_body_is_called_by_its_path() {
    let body = || Batch::new().build();
    let mut batch = Batch::new();
    Batch::for_each(&mut batch, "loop", vec![1_i64], 0, body());
    Batch::sub_batch_no_bind(&mut batch, "nested", body());
    assert_eq!(batch.build().queries.len(), 2);

    let names = OfflineNames::new();
    let mut batch = names.batch();
    Batch::for_each(&mut batch, "loop", vec![1_i64], 0, names.batch());
    Batch::sub_batch_no_bind(&mut batch, "nested", names.batch());
    let body = names_of(OfflineRequest::execute("shop", batch).unwrap());
    assert!(body.entries.iter().all(|entry| entry.body.is_some()));
}
