//! Auto-attached repo scope tables (FK1 §B.6): every dictionary-scoped
//! `try_*` entry registers its dictionary scope's `[repo, Inc]` table in the
//! batch, one entry per repo, with explicit `scopes()` / `scope_auto()` as
//! the override; nested sub-batch / for-each bodies lift their scopes to the
//! outer root and never re-declare them on the wire.

use std::rc::Rc;

use shamir_query_types::read::{FieldId, ScopeTable};

use crate::batch::Batch;
use crate::ddl::{self, CreateIndexBuildError};
use crate::dict::{Detached, DictError};
use crate::filter;
use crate::query::{Query, QueryBuildError};
use crate::write::{self, doc, BuilderError, RepoDictionaryScope};

const INC_A: [u8; 16] = [0x11; 16];
const INC_B: [u8; 16] = [0x22; 16];

fn fid(raw: u64) -> FieldId {
    FieldId::new(raw).expect("nonzero field id")
}

fn scope(repo: &str, inc: [u8; 16], fields: &[(&str, u64)]) -> Rc<RepoDictionaryScope> {
    let pairs = fields
        .iter()
        .map(|(name, raw)| ((*name).to_owned(), fid(*raw)))
        .collect::<Vec<_>>();
    Rc::new(RepoDictionaryScope::from_pairs(repo, inc, pairs).expect("valid repo scope"))
}

fn assert_one_scope(batch: &Batch, repo: &str, inc: [u8; 16]) {
    let scopes = batch.build().scopes;
    assert_eq!(
        scopes.len(),
        1,
        "expected exactly one scope entry: {scopes:?}"
    );
    assert_eq!(scopes[0].repo, repo);
    assert_eq!(scopes[0].incarnation, inc.to_vec());
}

#[test]
fn scope_auto_attached_for_each_entry_kind() {
    let dict = scope("main", INC_A, &[("id", 1), ("name", 2)]);
    let filter = filter::eq(dict.as_ref(), "id", 1_i64).expect("filter resolves");

    // insert
    let mut b = Batch::new();
    b.try_insert(
        "ins",
        write::insert("items").row(doc().set("id", 1_i64).unwrap()),
        dict.as_ref(),
    )
    .unwrap();
    assert_one_scope(&b, "main", INC_A);

    // upsert
    let mut b = Batch::new();
    b.try_upsert(
        "ups",
        write::upsert("items")
            .scoped(dict.clone())
            .key(doc().set("id", 1_i64).unwrap())
            .value(doc().set("name", "a").unwrap()),
    )
    .unwrap();
    assert_one_scope(&b, "main", INC_A);

    // update
    let mut b = Batch::new();
    b.try_update(
        "upd",
        write::update("items")
            .scoped(dict.clone())
            .where_(filter.clone())
            .set(doc().set("name", "b").unwrap()),
    )
    .unwrap();
    assert_one_scope(&b, "main", INC_A);

    // delete
    let mut b = Batch::new();
    b.try_delete(
        "del",
        write::delete("items").scoped(dict.clone()).where_(filter),
    )
    .unwrap();
    assert_one_scope(&b, "main", INC_A);

    // query (scope taken from Query::with_scope)
    let mut b = Batch::new();
    b.try_query(
        "q",
        Query::from("items").with_scope(dict).where_eq("id", 1_i64),
    )
    .unwrap();
    assert_one_scope(&b, "main", INC_A);
}

#[test]
fn one_scope_entry_per_repo_replacing_previous_auto_entry() {
    let dict_a = scope("main", INC_A, &[("id", 1)]);
    let dict_b = scope("main", INC_B, &[("id", 1)]);
    let other = scope("secondary", INC_A, &[("id", 1)]);

    let mut b = Batch::new();
    b.try_insert(
        "one",
        write::insert("items").row(doc().set("id", 1_i64).unwrap()),
        dict_a.as_ref(),
    )
    .unwrap();
    b.try_insert(
        "two",
        write::insert("items").row(doc().set("id", 2_i64).unwrap()),
        dict_b.as_ref(),
    )
    .unwrap();
    b.try_insert(
        "three",
        write::Insert::with_repo("secondary", "items").row(doc().set("id", 3_i64).unwrap()),
        other.as_ref(),
    )
    .unwrap();

    let scopes = b.build().scopes;
    assert_eq!(scopes.len(), 2, "one entry per repo: {scopes:?}");
    assert_eq!(scopes.iter().filter(|s| s.repo == "main").count(), 1);
    let main = scopes.iter().find(|s| s.repo == "main").unwrap();
    assert_eq!(
        main.incarnation,
        INC_B.to_vec(),
        "latest auto entry replaces prior one"
    );
    assert_eq!(
        scopes
            .iter()
            .find(|s| s.repo == "secondary")
            .unwrap()
            .incarnation,
        INC_A.to_vec()
    );
}

#[test]
fn explicit_scopes_and_scope_auto_override_auto_attachment() {
    let explicit = ScopeTable {
        repo: "main".to_string(),
        incarnation: INC_B.to_vec(),
    };
    let dict = scope("main", INC_A, &[("id", 1)]);

    // Batch::scopes before try_* wins.
    let mut b = Batch::new();
    b.scopes([explicit.clone()]);
    b.try_insert(
        "ins",
        write::insert("items").row(doc().set("id", 1_i64).unwrap()),
        dict.as_ref(),
    )
    .unwrap();
    let scopes = b.build().scopes;
    assert_eq!(scopes.len(), 1);
    assert_eq!(
        scopes[0].incarnation,
        INC_B.to_vec(),
        "explicit scopes override"
    );

    // Batch::scope_auto before try_* wins too.
    let mut b = Batch::new();
    b.scope_auto(scope("main", INC_B, &[("id", 1)]).as_ref());
    b.try_query("q", Query::from("items").with_scope(dict))
        .unwrap();
    let scopes = b.build().scopes;
    assert_eq!(scopes.len(), 1);
    assert_eq!(
        scopes[0].incarnation,
        INC_B.to_vec(),
        "scope_auto overrides"
    );

    // Explicit scopes after auto attachment still replaces the whole table.
    let dict2 = scope("main", INC_A, &[("id", 1)]);
    let mut b = Batch::new();
    b.try_insert(
        "ins",
        write::insert("items").row(doc().set("id", 1_i64).unwrap()),
        dict2.as_ref(),
    )
    .unwrap();
    b.scopes([explicit]);
    let scopes = b.build().scopes;
    assert_eq!(scopes.len(), 1);
    assert_eq!(scopes[0].incarnation, INC_B.to_vec());
}

#[test]
fn nested_sub_batch_and_for_each_lift_scopes_and_clear_inner() {
    let dict = scope("main", INC_A, &[("id", 1), ("order_id", 2)]);

    let mut inner = Batch::new();
    inner
        .try_insert(
            "row",
            write::insert("items").row(doc().set("id", 1_i64).unwrap()),
            dict.as_ref(),
        )
        .unwrap();
    let inner_request = inner.build();
    assert_eq!(
        inner_request.scopes.len(),
        1,
        "inner built with its own scope"
    );

    let mut outer = Batch::new();
    outer.sub_batch("sub", inner_request, shamir_collections::new_map());
    let req = outer.build();
    assert_eq!(req.scopes.len(), 1, "outer root carries the lifted scope");
    assert_eq!(req.scopes[0].repo, "main");
    assert_eq!(req.scopes[0].incarnation, INC_A.to_vec());
    let Some(shamir_query_types::batch::BatchOp::Batch(sub)) =
        req.queries.values().next().map(|e| &e.op)
    else {
        panic!("expected nested sub-batch op");
    };
    assert!(
        sub.batch.scopes.is_empty(),
        "nested batch must not re-declare scopes"
    );

    let mut loop_inner = Batch::new();
    loop_inner
        .try_insert(
            "audit",
            write::insert("audit_log").row(doc().set("order_id", 1_i64).unwrap()),
            dict.as_ref(),
        )
        .unwrap();
    let mut outer = Batch::new();
    outer.for_each("each", vec![crate::val::lit(1_i64)], 0, loop_inner.build());
    let req = outer.build();
    assert_eq!(
        req.scopes.len(),
        1,
        "outer root carries the lifted for_each scope"
    );
    let Some(shamir_query_types::batch::BatchOp::ForEach(fe)) =
        req.queries.values().next().map(|e| &e.op)
    else {
        panic!("expected for_each op");
    };
    assert!(
        fe.batch.scopes.is_empty(),
        "nested loop body must not re-declare scopes"
    );
}

#[test]
fn ddl_entries_declare_the_dictionary_they_lower_through() {
    let dict = scope("main", INC_A, &[("name", 1)]);
    let scope = dict.as_ref();
    let rule = || ddl::field(["name"]).string();

    let mut b = Batch::new();
    b.try_create_index(
        "i",
        ddl::create_index("by_name", "items").field("name"),
        scope,
    )
    .unwrap();
    assert_one_scope(&b, "main", INC_A);

    let mut b = Batch::new();
    b.try_add_schema_rule("r", ddl::add_schema_rule("items").rule(rule()), scope)
        .unwrap();
    assert_one_scope(&b, "main", INC_A);

    let mut b = Batch::new();
    b.try_remove_schema_rule("d", ddl::remove_schema_rule("items", ["name"]), scope)
        .unwrap();
    assert_one_scope(&b, "main", INC_A);

    let mut b = Batch::new();
    b.set_table_schema_scoped(
        "s",
        ddl::set_table_schema("items").rules([rule().build(scope).unwrap()]),
        scope,
    );
    assert_one_scope(&b, "main", INC_A);
}

#[test]
#[should_panic(expected = "use Batch::try_query")]
fn unwrap_build_refuses_to_drop_a_declared_scope() {
    let dict = scope("main", INC_A, &[("id", 1)]);
    Query::from("items").with_scope(dict).unwrap_build();
}

#[test]
fn bare_terminals_refuse_a_repo_dictionary() {
    let dict = scope("main", INC_A, &[("id", 1)]);
    let scope = dict.as_ref();
    let row = || doc().set("id", 1_i64).unwrap();
    let id_eq = filter::eq(scope, "id", 1_i64).unwrap();
    let id_path = || vec![vec!["id".to_string()]];
    let dropped = DictError::ScopeWouldBeDropped;
    let builder = BuilderError::Dictionary(dropped.clone());

    let query = Query::from("items").with_scope(dict.clone()).build();
    assert_eq!(
        query.unwrap_err(),
        QueryBuildError::Dictionary(dropped.clone())
    );
    assert_eq!(
        write::insert("items").row(row()).build(scope).unwrap_err(),
        builder
    );
    let update = write::update("items").scoped(dict.clone()).set(row());
    assert_eq!(update.build().unwrap_err(), builder);
    let upsert = write::upsert("items")
        .scoped(dict.clone())
        .key(row())
        .value(row());
    assert_eq!(upsert.build().unwrap_err(), builder);
    let delete = write::delete("items").scoped(dict.clone()).where_(id_eq);
    assert_eq!(delete.build().unwrap_err(), builder);
    let remove = ddl::remove_schema_rule("items", ["id"]).build(scope);
    assert_eq!(remove.unwrap_err(), dropped);
    let add = ddl::add_schema_rule("items")
        .rule(ddl::field(["id"]).int())
        .build(scope);
    assert_eq!(add.unwrap_err(), builder);

    let index = || ddl::create_index("by_id", "items");
    for refused in [
        index().field("id").build(scope),
        index().field("id").try_build(scope),
        index().hash(scope, id_path()),
        index().sorted_index(scope, vec!["id".to_string()]),
    ] {
        assert!(matches!(
            refused,
            Err(CreateIndexBuildError::Dictionary(
                DictError::ScopeWouldBeDropped
            ))
        ));
    }
}

#[test]
fn batch_entries_keep_the_dictionary_of_typed_and_try_op_values() {
    let dict = scope("main", INC_A, &[("id", 1), ("name", 2)]);

    let mut b = Batch::new();
    b.try_create_index_with("i", dict.as_ref(), |scope| {
        ddl::create_index("by_id", "items").hash(scope, vec![vec!["id".to_string()]])
    })
    .unwrap();
    assert_one_scope(&b, "main", INC_A);

    let mut b = Batch::new();
    b.try_op(
        "u",
        write::update("items")
            .scoped(dict.clone())
            .set(doc().set("name", "b").unwrap()),
    )
    .unwrap();
    assert_one_scope(&b, "main", INC_A);
}

#[test]
fn detached_scope_yields_bare_values_for_a_declaring_caller() {
    let dict = scope("main", INC_A, &[("id", 1)]);

    let query = Query::from("items")
        .with_scope(Rc::new(Detached(dict.clone())))
        .where_eq("id", 1_i64)
        .build()
        .unwrap();
    let index = ddl::create_index("by_id", "items")
        .field("id")
        .build(&Detached(dict.as_ref()))
        .unwrap();

    let mut b = Batch::new();
    b.scope_auto(dict.as_ref());
    b.query("q", query);
    b.op("i", index);
    assert_one_scope(&b, "main", INC_A);
}
