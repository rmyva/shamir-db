//! Alias-reference normalization shared by the planner and (eventually)
//! query builders.
//!
//! `extract_base_alias` strips the leading `@` reference marker and any
//! trailing path (`[0]`, `.field`, or a mix) from a `$query`/`after`
//! reference string, leaving the bare alias used as a key in the batch's
//! `queries` map.

/// Extract the base alias from a reference string like `"@users[0].id"` or
/// bare `"users"` → `"users"`.
///
/// The leading `@` is the explicit reference marker (per spec) and is
/// stripped before lookup against the queries map (whose keys never carry
/// `@`). Both forms are accepted on input — `@user` and bare `user` map to
/// the same alias — but the canonical, documented form is **with** the `@`.
pub fn extract_base_alias(s: &str) -> String {
    let s = s.strip_prefix('@').unwrap_or(s);
    s.find(['[', '.'])
        .map(|pos| s[..pos].to_string())
        .unwrap_or_else(|| s.to_string())
}
