//! Typed text-only edits for Ktav profiles in admin tests.

use ktav::Value;

/// Set a string-valued setting.
pub(crate) fn set_string(text: &str, path: &str, value: &str) -> String {
    ktav::edit::edit_value(text, path, &Value::String(value.into()))
        .unwrap_or_else(|error| panic!("edit Ktav setting `{path}` failed: {error:?}"))
}

/// Remove an existing Ktav setting.
pub(crate) fn remove_setting(text: &str, path: &str) -> String {
    ktav::edit::remove_value(text, path)
        .unwrap_or_else(|error| panic!("remove Ktav setting `{path}` failed: {error:?}"))
}
