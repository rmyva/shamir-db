//! The words of one search, joined before the postings are read.

use shamir_collections::TFxMap;
use shamir_storage::error::DbError;

use crate::backends::backend::IndexError;

/// Most different words one full-text query may hold.
pub(crate) const MAX_QUERY_WORDS: usize = 1024;

/// Each different word once, in order of first appearance, with the number of
/// times the query holds it.
pub(crate) fn join_query_words(words: &[Vec<u8>]) -> Result<Vec<(&[u8], u32)>, IndexError> {
    let mut seen: TFxMap<&[u8], usize> = TFxMap::default();
    let mut joined: Vec<(&[u8], u32)> = Vec::new();
    for word in words {
        if let Some(&at) = seen.get(word.as_slice()) {
            joined[at].1 = joined[at].1.saturating_add(1);
        } else if joined.len() < MAX_QUERY_WORDS {
            seen.insert(word, joined.len());
            joined.push((word, 1));
        } else {
            return Err(IndexError::Db(Box::new(DbError::Validation(format!(
                "full-text query holds more than {MAX_QUERY_WORDS} different words"
            )))));
        }
    }
    Ok(joined)
}
