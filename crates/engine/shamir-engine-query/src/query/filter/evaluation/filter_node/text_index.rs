//! `fts` evaluated row by row with the tokenizer of the field's text index.

use std::sync::Arc;

use shamir_collections::TFxSet;
use shamir_types::core::interner::InternerKey;

use super::FilterNode;
use crate::index2::backend::{IndexBackend, IndexError};

/// The text index of a field path, when it has one.
type TextIndexOf<'a> = dyn Fn(&[u64]) -> Option<Arc<dyn IndexBackend>> + 'a;

/// An `fts` query as the text index on its field reads it.
pub struct IndexedText {
    index: Arc<dyn IndexBackend>,
    query: Vec<Vec<u8>>,
}

impl IndexedText {
    /// What a lookup in the index answers for a row holding `text`: nothing
    /// for a query without words.
    pub(super) fn matches(&self, text: &str, mode_and: bool) -> bool {
        if self.query.is_empty() {
            return false;
        }
        // A text the index refuses has no postings.
        let Ok(words) = self.index.tokenize_query(text) else {
            return false;
        };
        let words: TFxSet<Vec<u8>> = words.into_iter().collect();
        if mode_and {
            self.query.iter().all(|word| words.contains(word))
        } else {
            self.query.iter().any(|word| words.contains(word))
        }
    }
}

impl FilterNode {
    /// The field paths the `fts` nodes of this tree search.
    pub fn text_search_fields(&self) -> Vec<Vec<u64>> {
        fn walk(node: &FilterNode, out: &mut Vec<Vec<u64>>) {
            match node {
                FilterNode::And(children) | FilterNode::Or(children) => {
                    children.iter().for_each(|child| walk(child, out));
                }
                FilterNode::Not(inner) => walk(inner, out),
                FilterNode::FtsMatch { field_path, .. } => {
                    out.push(field_path.iter().map(InternerKey::id).collect());
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        walk(self, &mut out);
        out
    }

    /// Make every `fts` node whose field `index_of` knows compare words as
    /// that index does. The others keep the literal comparison.
    ///
    /// A query the tokenizer refuses is an error: a node that matched nothing
    /// would match every row under `not`.
    pub fn use_text_indexes(&mut self, index_of: &TextIndexOf<'_>) -> Result<(), IndexError> {
        match self {
            FilterNode::And(children) | FilterNode::Or(children) => {
                for child in children {
                    child.use_text_indexes(index_of)?;
                }
            }
            FilterNode::Not(inner) => inner.use_text_indexes(index_of)?,
            FilterNode::FtsMatch {
                field_path,
                query,
                indexed,
                ..
            } => {
                let path: Vec<u64> = field_path.iter().map(InternerKey::id).collect();
                if let Some(index) = index_of(&path) {
                    let query = index.tokenize_query(query)?;
                    *indexed = Some(IndexedText { index, query });
                }
            }
            _ => {}
        }
        Ok(())
    }
}
