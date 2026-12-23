//! Point edits of Ktav config text through `ktav::edit` for the lib tests.

/// Replace an existing setting; a missing or ill-formed target panics with its path.
pub(crate) fn edit_value(text: &str, path: &str, value: &ktav::Value) -> String {
    ktav::edit::edit_value(text, path, value)
        .unwrap_or_else(|error| panic!("failed to edit ktav setting {path:?}: {error:?}"))
}

/// Add a new setting to an existing object; an existing key panics.
pub(crate) fn insert_value(text: &str, path: &str, value: &ktav::Value) -> String {
    ktav::edit::insert_value(text, path, value)
        .unwrap_or_else(|error| panic!("failed to insert ktav setting {path:?}: {error:?}"))
}

/// Remove an existing setting.
pub(crate) fn remove_value(text: &str, path: &str) -> String {
    ktav::edit::remove_value(text, path)
        .unwrap_or_else(|error| panic!("failed to remove ktav setting {path:?}: {error:?}"))
}

/// Rename an existing object member in place.
pub(crate) fn rename_key(text: &str, path: &str, new_key: &str) -> String {
    ktav::edit::rename_key(text, path, new_key)
        .unwrap_or_else(|error| panic!("failed to rename ktav setting {path:?}: {error:?}"))
}
