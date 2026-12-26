use crate::backends::backend::IndexError;
use crate::fts::query_words::{join_query_words, MAX_QUERY_WORDS};
use shamir_storage::error::DbError;

#[test]
fn equal_words_are_joined_with_their_weight() {
    let mut words = vec![b"rust".to_vec(); 10_000];
    words.insert(1, b"ok".to_vec());
    let joined = join_query_words(&words).unwrap();
    assert_eq!(
        joined,
        vec![(b"rust".as_slice(), 10_000), (b"ok".as_slice(), 1)]
    );
}

#[test]
fn different_words_are_limited() {
    let mut words: Vec<Vec<u8>> = (0..MAX_QUERY_WORDS)
        .map(|i| i.to_string().into_bytes())
        .collect();
    words.push(b"0".to_vec());
    assert_eq!(join_query_words(&words).unwrap().len(), MAX_QUERY_WORDS);

    words.push(b"one more".to_vec());
    assert!(matches!(
        join_query_words(&words),
        Err(IndexError::Db(error)) if matches!(*error, DbError::Validation(_))
    ));
}
