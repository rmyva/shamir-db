//! The typed mutation target of `chmod` / `chown` / `chgrp` must match the
//! addressed selector form.

use shamir_query_types::admin::ResourceRef;
use shamir_query_types::read::receipts::{ListDirectoryReceipt, TypedReplyDto, UserDirectoryEntry};
use shamir_query_types::read::{QueryRecord, QueryResult};

use super::{mutation_resource, user_id, Selector};
use crate::shell::output::ShellError;

/// The typed mutation target follows the selector FORM: `db:root` is the
/// DATABASE `root`, while the bare `root` stays the synthetic root and is
/// refused. Mutant: treating `db:root` as Root.
#[test]
fn mutation_targets_follow_the_selector_form() {
    assert!(matches!(
        mutation_resource(&Selector::Root),
        Err(ShellError::RootMutation)
    ));
    assert!(matches!(
        mutation_resource(&Selector::Database(String::from("root"))),
        Ok(ResourceRef::Database { database }) if database == "root"
    ));
    assert!(matches!(
        mutation_resource(&Selector::Compiler),
        Ok(ResourceRef::Compiler { compiler: true })
    ));
    assert!(matches!(
        mutation_resource(&Selector::Function(String::from("math/abs"))),
        Ok(ResourceRef::Function { function }) if function == "math/abs"
    ));
    assert!(matches!(
        mutation_resource(&Selector::Resource(vec![String::from("billing")])),
        Ok(ResourceRef::Database { database }) if database == "billing"
    ));
    assert!(matches!(
        mutation_resource(&Selector::Resource(vec![
            String::from("billing"),
            String::from("main"),
        ])),
        Ok(ResourceRef::Store { store }) if store[0] == "billing" && store[1] == "main"
    ));
    assert!(matches!(
        mutation_resource(&Selector::Resource(vec![
            String::from("billing"),
            String::from("main"),
            String::from("invoices"),
        ])),
        Ok(ResourceRef::Table { table })
            if table[0] == "billing" && table[1] == "main" && table[2] == "invoices"
    ));
}

/// The server stores a name in one form, and an operator types another one. An
/// account an earlier version stored as it was typed comes first.
#[test]
fn an_owner_is_found_under_any_spelling_of_its_name() {
    let users = [("alice", 1), ("Bob", 2), ("bob", 3)].map(|(name, id)| UserDirectoryEntry {
        name: name.to_owned(),
        principal64: id,
        superuser: false,
        database: None,
    });
    let reply = TypedReplyDto::ListDirectory(ListDirectoryReceipt::Users(users.into()));
    let result =
        QueryResult::default().with_records(vec![QueryRecord::TypedReply(Box::new(reply))]);

    for (typed, id) in [("alice", 1), ("Alice", 1), ("Bob", 2), ("BOB", 3)] {
        assert!(
            matches!(user_id(&result, typed), Ok(found) if found == id),
            "{typed}"
        );
    }
    for unknown in ["carol", "two words"] {
        assert!(matches!(
            user_id(&result, unknown),
            Err(ShellError::UnknownPrincipal)
        ));
    }
}
