//! Full-text search primitives: BM25 scoring and tokenizers.

pub mod bm25;
pub(crate) mod ngram_budget;
pub(crate) mod query_words;
pub mod tokenizer;
