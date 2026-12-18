//! Shared fixtures for the filter evaluation tests.

// Visible across the whole `filter::tests` tree (caches/, evaluation/ and
// eval_tests/ all share these fixtures). Test-tree scope only.
pub(in crate::query::filter::tests) mod helpers;
