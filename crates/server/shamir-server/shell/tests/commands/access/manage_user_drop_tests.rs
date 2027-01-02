//! Exact-first then normalized-form lookup for stored user-drop spelling.

use shamir_query_types::read::receipts::UserDirectoryEntry;

use super::stored_user_name;

fn user(name: &str, principal64: u64) -> UserDirectoryEntry {
    UserDirectoryEntry {
        name: name.to_owned(),
        principal64,
        superuser: false,
        database: None,
    }
}

#[test]
fn user_drop_prefers_exact_spelling_then_login_form_fallback() {
    let users = [user("Admin", 1), user("admin", 2)];

    assert_eq!(stored_user_name(&users, "Admin").as_deref(), Some("Admin"));
    assert_eq!(stored_user_name(&users, "ADMIN").as_deref(), Some("admin"));
    assert_eq!(stored_user_name(&users, "aDmIn").as_deref(), Some("admin"));
    assert_eq!(stored_user_name(&users, "missing").as_deref(), None);
}
