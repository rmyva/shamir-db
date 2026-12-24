//! Compiled patterns shared by the process: a bounded `scc::HashCache`. A hit
//! takes a shared lock of one bucket; compilation happens outside of any lock.
//!
//! Patterns come from users, so both the number of entries and the size of one
//! compiled program are bounded, and a full cache replaces one entry: nobody
//! can fill it for good.

use crate::registry::ScalarError;
use regex::{Regex, RegexBuilder};
use scc::HashCache;
use shamir_collections::THasher;
use std::sync::OnceLock;

const REGEX_CACHE_MAX: usize = 128;

/// Longest pattern, the limit filters apply too.
const MAX_PATTERN_LENGTH: usize = 64 * 1024;

/// Largest compiled program of one pattern.
const MAX_PROGRAM_SIZE: usize = 2 * 1024 * 1024;

static CACHE: OnceLock<HashCache<String, Regex, THasher>> = OnceLock::new();

fn cache() -> &'static HashCache<String, Regex, THasher> {
    CACHE
        .get_or_init(|| HashCache::with_capacity_and_hasher(0, REGEX_CACHE_MAX, THasher::default()))
}

/// Compile `pat`, reusing the shared cache. Invalid and oversized patterns
/// yield `ScalarError("bad_regex")`.
pub(crate) fn compile(pat: &str) -> Result<Regex, ScalarError> {
    if let Some(entry) = cache().read_sync(pat, |_, v| v.clone()) {
        return Ok(entry);
    }
    if pat.len() > MAX_PATTERN_LENGTH {
        return Err(ScalarError::builtin("bad_regex"));
    }
    let re = RegexBuilder::new(pat)
        .size_limit(MAX_PROGRAM_SIZE)
        .build()
        .map_err(|_| ScalarError::builtin("bad_regex"))?;
    // An error means that another thread cached the same pattern first.
    let _ = cache().put_sync(pat.to_string(), re.clone());
    Ok(re)
}

/// Whether `pat` is currently cached (test/inspection hook).
#[cfg(test)]
pub(crate) fn is_cached(pat: &str) -> bool {
    cache().contains_sync(pat)
}

/// Number of cached patterns.
#[cfg(test)]
pub(crate) fn cached_patterns() -> usize {
    let mut count = 0;
    cache().iter_sync(|_, _| {
        count += 1;
        true
    });
    count
}
