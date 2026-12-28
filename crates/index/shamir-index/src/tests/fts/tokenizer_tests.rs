use crate::kind::{StemLanguage, TokenizerKind};
use crate::tokenizer::{
    build_tokenizer, token_identity, FullTokenizer, NgramTokenizer, Tokenizer, UnicodeTokenizer,
    WhitespaceTokenizer,
};
use std::borrow::Cow;
use std::cell::Cell;

#[test]
fn whitespace_basic() {
    let t = WhitespaceTokenizer;
    let tokens = t.tokenize("Hello World  foo");
    assert_eq!(tokens, vec!["hello", "world", "foo"]);
}

#[test]
fn whitespace_already_lowercase() {
    let t = WhitespaceTokenizer;
    let tokens = t.tokenize("already lower 123");
    assert!(tokens.iter().all(|t| matches!(t, Cow::Borrowed(_))));
}

#[test]
fn whitespace_empty() {
    let t = WhitespaceTokenizer;
    assert!(t.tokenize("").is_empty());
    assert!(t.tokenize("   ").is_empty());
}

#[test]
fn unicode_splits_on_punctuation() {
    let t = UnicodeTokenizer;
    let tokens = t.tokenize("alice@example.com — hello!");
    assert_eq!(tokens, vec!["alice", "example", "com", "hello"]);
}

#[test]
fn unicode_cyrillic() {
    let t = UnicodeTokenizer;
    let tokens = t.tokenize("Привет Мир");
    assert_eq!(tokens, vec!["привет", "мир"]);
}

#[test]
fn unicode_mixed() {
    let t = UnicodeTokenizer;
    let tokens = t.tokenize("foo123 BAR baz");
    assert_eq!(tokens, vec!["foo123", "bar", "baz"]);
}

#[test]
fn unicode_keeps_attached_accent() {
    let t = UnicodeTokenizer;
    assert_eq!(t.tokenize("caf\u{0301}e"), vec!["caf\u{0301}e"]);
    assert_eq!(t.tokenize("caf\u{0301}es"), vec!["caf\u{0301}es"]);
    assert_eq!(
        t.tokenize("caf\u{0301}e, tr\u{0301}es bien"),
        vec!["caf\u{0301}e", "tr\u{0301}es", "bien"]
    );
}

#[test]
fn unicode_drops_unattached_accent() {
    // A stress mark with no word to attach to starts nothing and joins
    // nothing: it stays a separator, as before.
    let t = UnicodeTokenizer;
    assert_eq!(t.tokenize("\u{0301}abc"), vec!["abc"]);
    assert_eq!(
        t.tokenize("ab\u{0301}\u{0301}cd"),
        vec!["ab\u{0301}\u{0301}cd"]
    );
    assert_eq!(t.tokenize("ab \u{0301} cd"), vec!["ab", "cd"]);
    assert!(t.tokenize("\u{0301}").is_empty());
}

#[test]
fn rv_index_605eec5d_golden_token_hash() {
    assert_eq!(
        token_identity("hello"),
        vec![0x06, 0, 0, 0, 5, b'h', b'e', b'l', b'l', b'o']
    );
    assert_eq!(token_identity("привет"), {
        let mut v = vec![0x06, 0, 0, 0, 12];
        v.extend_from_slice("привет".as_bytes());
        v
    });
    assert_eq!(token_identity(""), vec![0x06, 0, 0, 0, 0]);
}

#[test]
fn token_identity_deterministic() {
    assert_eq!(token_identity("hello"), token_identity("hello"));
    assert_ne!(token_identity("hello"), token_identity("world"));
}

#[test]
fn token_identity_is_encoded_once_per_distinct_token() {
    let tokenizer = build_tokenizer(&TokenizerKind::Whitespace);
    let calls = Cell::new(0);
    let repeated = "alpha ".repeat(1000);
    tokenizer.for_each_token_identity_with(
        &repeated,
        |token| {
            calls.set(calls.get() + 1);
            token_identity(token)
        },
        |_| {},
    );
    assert_eq!(calls.get(), 1);
    calls.set(0);
    let (freq, doc_len) = tokenizer
        .try_token_frequencies_with(&repeated, |token| {
            calls.set(calls.get() + 1);
            token_identity(token)
        })
        .expect("token frequencies");
    assert_eq!(calls.get(), 1);
    assert_eq!(doc_len, 1000);
    assert_eq!(freq.len(), 1);
    assert_eq!(freq.get(&token_identity("alpha")), Some(&1000));
    calls.set(0);
    let (distinct_freq, distinct_doc_len) = tokenizer
        .try_token_frequencies_with("alpha alpha beta alpha", |token| {
            calls.set(calls.get() + 1);
            token_identity(token)
        })
        .expect("token frequencies");
    assert_eq!(calls.get(), 2);
    assert_eq!(distinct_doc_len, 4);
    assert_eq!(distinct_freq.len(), 2);
    assert_eq!(distinct_freq.get(&token_identity("alpha")), Some(&3));
    assert_eq!(distinct_freq.get(&token_identity("beta")), Some(&1));
    calls.set(0);
    let mut actual = Vec::new();
    tokenizer.for_each_token_identity_with(
        "alpha alpha beta alpha",
        |token| {
            calls.set(calls.get() + 1);
            token_identity(token)
        },
        |identity| actual.push(identity.to_vec()),
    );
    assert_eq!(calls.get(), 2);
    assert_eq!(
        actual,
        ["alpha", "alpha", "beta", "alpha"]
            .into_iter()
            .map(token_identity)
            .collect::<Vec<_>>()
    );
}

// RV-INDEX-TITLECASE: a titlecase letter (U+01C5 `ǅ`, category Lt) is not
// `is_uppercase()`, yet it folds (`ǅ` → `ǆ`). The old fast path left such a
// word unchanged, so an inserted `ǅungla` was not found by `ǆungla`.
#[test]
fn rv_index_titlecase_folds_in_whitespace_and_unicode() {
    let ws = WhitespaceTokenizer.tokenize("\u{01C5}ungla \u{01C6}ungla \u{01C4}UNGLA");
    assert_eq!(
        ws,
        vec!["\u{01C6}ungla"; 3],
        "titlecase, lowercase and uppercase spellings must fold to one token"
    );
    let uni = UnicodeTokenizer.tokenize("\u{01C5}ungla,\u{01C6}ungla");
    assert_eq!(uni, vec!["\u{01C6}ungla", "\u{01C6}ungla"]);

    let borrowed = WhitespaceTokenizer.tokenize("plain 123");
    assert!(
        borrowed.iter().all(|t| matches!(t, Cow::Borrowed(_))),
        "already-lowercase words must stay borrowed"
    );
}

#[test]
fn rv_index_titlecase_folds_in_full_pipeline() {
    let t = FullTokenizer::new(StemLanguage::Russian, false, false);
    let doc = t.tokenize("\u{01C5}ungla");
    let query = t.tokenize("\u{01C6}ungla");
    assert_eq!(doc, query, "full pipeline must fold titlecase like queries");
}

// ----- Full tokenizer: stemming -----

#[test]
fn english_stem_normalises_runs() {
    let t = FullTokenizer::new(StemLanguage::English, false, true);
    let running = t.tokenize("running");
    let runs = t.tokenize("runs");
    assert_eq!(
        running, runs,
        "running and runs should stem to the same token"
    );
}

#[test]
fn russian_stem_basic() {
    let t = FullTokenizer::new(StemLanguage::Russian, false, true);
    let tokens = t.tokenize("бежал");
    assert!(!tokens.is_empty(), "should produce at least one token");
    let stemmed = &tokens[0];
    assert!(!stemmed.is_empty());
}

// ----- Full tokenizer: stopwords -----

#[test]
fn english_stopwords_filtered() {
    let t = FullTokenizer::new(StemLanguage::English, true, false);
    let tokens = t.tokenize("the cat");
    let strs: Vec<&str> = tokens.iter().map(|c| c.as_ref()).collect();
    assert_eq!(strs, vec!["cat"], "the should be filtered as stopword");
}

#[test]
fn russian_stopwords_filtered() {
    let t = FullTokenizer::new(StemLanguage::Russian, true, false);
    let tokens = t.tokenize("и кот");
    let strs: Vec<&str> = tokens.iter().map(|c| c.as_ref()).collect();
    assert_eq!(strs, vec!["кот"], "и should be filtered as stopword");
}

// ----- build_tokenizer helper -----

#[test]
fn build_tokenizer_whitespace() {
    let t = build_tokenizer(&TokenizerKind::Whitespace);
    let tokens = t.tokenize("Hello World");
    assert_eq!(tokens, vec!["hello", "world"]);
}

#[test]
fn build_tokenizer_full_en() {
    let t = build_tokenizer(&TokenizerKind::Full {
        language: StemLanguage::English,
        stopwords: true,
        stem: true,
    });
    let tokens = t.tokenize("the cats are running");
    let strs: Vec<&str> = tokens.iter().map(|c| c.as_ref()).collect();
    assert!(!strs.contains(&"the"), "stopword 'the' should be filtered");
    assert!(!strs.contains(&"are"), "stopword 'are' should be filtered");
}

// ----- Stemming: new languages -----

#[test]
fn french_stem_inflections() {
    let t = FullTokenizer::new(StemLanguage::French, false, true);
    let a = t.tokenize("chats");
    let b = t.tokenize("chat");
    assert_eq!(a, b, "French: chats and chat should stem identically");
}

#[test]
fn german_stem_produces_output() {
    let t = FullTokenizer::new(StemLanguage::German, false, true);
    let tokens = t.tokenize("laufen");
    assert!(!tokens.is_empty());
    assert!(!tokens[0].is_empty());
}

#[test]
fn spanish_stem_inflections() {
    let t = FullTokenizer::new(StemLanguage::Spanish, false, true);
    let a = t.tokenize("corriendo");
    let b = t.tokenize("corre");
    // Both should produce non-empty stems; Snowball may or may not
    // unify them but they must be non-empty.
    assert!(!a.is_empty());
    assert!(!b.is_empty());
}

#[test]
fn italian_stem_produces_output() {
    let t = FullTokenizer::new(StemLanguage::Italian, false, true);
    let tokens = t.tokenize("correndo");
    assert!(!tokens.is_empty());
    assert!(!tokens[0].is_empty());
}

#[test]
fn stopwords_graceful_for_unsupported_language() {
    // French has no curated stopword set — requesting stopwords
    // should be a no-op (no error, no filtering).
    let t = FullTokenizer::new(StemLanguage::French, true, false);
    let tokens = t.tokenize("le chat");
    let strs: Vec<&str> = tokens.iter().map(|c| c.as_ref()).collect();
    // "le" is NOT filtered because there's no French stopword list.
    assert_eq!(strs, vec!["le", "chat"]);
}

// ----- NgramTokenizer -----

#[test]
fn ngram_hello_n3() {
    let t = NgramTokenizer::new(3);
    let tokens = t.tokenize("hello");
    let strs: Vec<&str> = tokens.iter().map(|c| c.as_ref()).collect();
    assert_eq!(strs, vec!["hel", "ell", "llo"]);
}

#[test]
fn ngram_short_word() {
    let t = NgramTokenizer::new(3);
    let tokens = t.tokenize("hi");
    let strs: Vec<&str> = tokens.iter().map(|c| c.as_ref()).collect();
    assert_eq!(strs, vec!["hi"], "word shorter than n emitted whole");
}

#[test]
fn ngram_n2_abc() {
    let t = NgramTokenizer::new(2);
    let tokens = t.tokenize("abc");
    let strs: Vec<&str> = tokens.iter().map(|c| c.as_ref()).collect();
    assert_eq!(strs, vec!["ab", "bc"]);
}

#[test]
fn ngram_splits_on_punctuation() {
    let t = NgramTokenizer::new(2);
    let tokens = t.tokenize("ab-cd");
    let strs: Vec<&str> = tokens.iter().map(|c| c.as_ref()).collect();
    assert_eq!(strs, vec!["ab", "cd"]);
}

#[test]
fn ngram_zero_treated_as_one() {
    let t = NgramTokenizer::new(0);
    let tokens = t.tokenize("hi");
    let strs: Vec<&str> = tokens.iter().map(|c| c.as_ref()).collect();
    assert_eq!(strs, vec!["h", "i"]);
}

#[test]
fn ngram_lowercases() {
    let t = NgramTokenizer::new(3);
    let tokens = t.tokenize("HELLO");
    let strs: Vec<&str> = tokens.iter().map(|c| c.as_ref()).collect();
    assert_eq!(strs, vec!["hel", "ell", "llo"]);
}

// ----- build_tokenizer: ngram + full French -----

#[test]
fn build_tokenizer_ngram() {
    let t = build_tokenizer(&TokenizerKind::Ngram { n: 3 });
    let tokens = t.tokenize("hello");
    let strs: Vec<&str> = tokens.iter().map(|c| c.as_ref()).collect();
    assert_eq!(strs, vec!["hel", "ell", "llo"]);
}

#[test]
fn build_tokenizer_full_french() {
    let t = build_tokenizer(&TokenizerKind::Full {
        language: StemLanguage::French,
        stopwords: true,
        stem: true,
    });
    let tokens = t.tokenize("chats");
    assert!(!tokens.is_empty(), "French stemmer should produce output");
}

// RV-INDEX-A570106D: non-ASCII uppercase was left Borrowed (unfolded)
// by the ASCII-byte predicate.
#[test]
fn rv_index_a570106d_whitespace_folds_non_ascii_upper() {
    let t = WhitespaceTokenizer;
    let tokens = t.tokenize("Москва москва");
    assert_eq!(tokens, vec!["москва", "москва"]);
    assert!(
        matches!(tokens[0], Cow::Owned(_)),
        "first token must be folded (Owned)"
    );
}

#[test]
fn rv_index_a570106d_full_folds_non_ascii_upper() {
    let t = FullTokenizer::new(StemLanguage::Greek, false, false);
    let tokens = t.tokenize("Αθήνα αθήνα");
    assert_eq!(tokens.len(), 2);
    assert_eq!(tokens[0], tokens[1]);
    assert_eq!(tokens[0], tokens[0].to_lowercase());

    let t = FullTokenizer::new(StemLanguage::Russian, false, false);
    let tokens = t.tokenize("Москва");
    assert_eq!(tokens, vec!["москва"]);
}

#[test]
fn full_tokenizer_cuts_words_at_punctuation() {
    let t = FullTokenizer::new(StemLanguage::English, true, true);
    assert_eq!(t.tokenize("The, cats... the-dogs."), vec!["cat", "dog"]);
}

#[test]
fn full_tokenizer_keeps_marks_inside_a_word() {
    let t = FullTokenizer::new(StemLanguage::Tamil, false, false);
    // A virama and a combining stress mark do not end a word.
    for word in [
        "\u{ba4}\u{bae}\u{bbf}\u{bb4}\u{bcd}",
        "\u{437}\u{430}\u{301}\u{43c}\u{43e}\u{43a}",
    ] {
        assert_eq!(t.tokenize(word), vec![word]);
    }
}

#[test]
fn full_tokenizer_empty_and_punctuation_only_yield_nothing() {
    let t = FullTokenizer::new(StemLanguage::English, true, true);
    assert!(t.tokenize("").is_empty());
    assert!(t.tokenize("...").is_empty());
    assert!(t.tokenize(" , ! ? ; ").is_empty());
}

#[test]
fn russian_punctuation_neighbors_stem_like_spaced_words() {
    let t = FullTokenizer::new(StemLanguage::Russian, false, true);
    let punct = t.tokenize("кот,кот");
    let spaced = t.tokenize("кот кот");
    assert_eq!(punct.len(), 2, "punctuation must split into two words");
    assert_eq!(punct, spaced);
    assert!(!punct[0].is_empty());
    assert!(!punct[1].is_empty());
}

#[test]
fn whitespace_tokenizer_keeps_punctuation_attached() {
    let t = WhitespaceTokenizer;
    assert_eq!(t.tokenize("cats,"), vec!["cats,"]);
    assert_eq!(t.tokenize("(cats)"), vec!["(cats)"]);
}

// #2607: an ASCII apostrophe is punctuation, not a word character, so
// "don't" and "it's" split into two words each; the stop-word check runs on
// the split parts against the curated English list ("it" is a stop word,
// "don", "t" and "s" are not).
#[test]
fn rv_index_2607_ascii_apostrophe_splits_with_english_stopwords() {
    let t = FullTokenizer::new(StemLanguage::English, true, true);
    assert_eq!(t.tokenize("don't"), vec!["don", "t"]);
    assert_eq!(t.tokenize("it's"), vec!["s"]);
    assert_eq!(
        t.tokenize("don't it's don't"),
        vec!["don", "t", "s", "don", "t"]
    );

    // Without the English stop-word list the "it" part survives.
    let t = FullTokenizer::new(StemLanguage::English, false, false);
    assert_eq!(t.tokenize("it's"), vec!["it", "s"]);
}
