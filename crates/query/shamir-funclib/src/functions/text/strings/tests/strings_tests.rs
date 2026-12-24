use crate::functions::text::regex_cache;
use crate::registry::{v_bool, v_int, v_list, v_str, ScalarRegistry};
use crate::strings;
use shamir_types::types::value::QueryValue;

fn reg() -> ScalarRegistry {
    let mut r = ScalarRegistry::new();
    strings::register(&mut r);
    r
}

fn s(x: &str) -> QueryValue {
    QueryValue::Str(x.to_string())
}

#[test]
fn lower_upper() {
    let r = reg();
    assert_eq!(r.call("lower", &[s("AbC")]).unwrap(), v_str("abc".into()));
    assert_eq!(r.call("upper", &[s("AbC")]).unwrap(), v_str("ABC".into()));
    // error: wrong type
    assert_eq!(
        r.call("lower", &[QueryValue::Int(1)]).unwrap_err().code,
        "type_mismatch"
    );
    assert_eq!(
        r.call("upper", &[QueryValue::Int(1)]).unwrap_err().code,
        "type_mismatch"
    );
}

#[test]
fn trim_family() {
    let r = reg();
    assert_eq!(r.call("trim", &[s("  hi  ")]).unwrap(), v_str("hi".into()));
    assert_eq!(
        r.call("ltrim", &[s("  hi  ")]).unwrap(),
        v_str("hi  ".into())
    );
    assert_eq!(
        r.call("rtrim", &[s("  hi  ")]).unwrap(),
        v_str("  hi".into())
    );
    // arity: trim takes exactly one arg
    assert_eq!(r.call("trim", &[]).unwrap_err().code, "arity");
}

#[test]
fn length_and_byte_length() {
    let r = reg();
    // "é" is one char but two UTF-8 bytes.
    assert_eq!(r.call("length", &[s("é")]).unwrap(), v_int(1));
    assert_eq!(r.call("byte_length", &[s("é")]).unwrap(), v_int(2));
    // error: wrong type
    assert_eq!(
        r.call("length", &[QueryValue::Bool(true)])
            .unwrap_err()
            .code,
        "type_mismatch"
    );
}

#[test]
fn substring_ok_and_err() {
    let r = reg();
    assert_eq!(
        r.call(
            "substring",
            &[s("hello"), QueryValue::Int(1), QueryValue::Int(3)]
        )
        .unwrap(),
        v_str("ell".into())
    );
    // start past end -> empty string (not an error)
    assert_eq!(
        r.call(
            "substring",
            &[s("hi"), QueryValue::Int(9), QueryValue::Int(3)]
        )
        .unwrap(),
        v_str("".into())
    );
    // negative start -> out_of_range
    assert_eq!(
        r.call(
            "substring",
            &[s("hi"), QueryValue::Int(-1), QueryValue::Int(1)]
        )
        .unwrap_err()
        .code,
        "out_of_range"
    );
}

#[test]
fn concat_nary() {
    let r = reg();
    assert_eq!(
        r.call("concat", &[s("a"), s("b"), s("c")]).unwrap(),
        v_str("abc".into())
    );
    // error: non-string arg
    assert_eq!(
        r.call("concat", &[s("a"), QueryValue::Int(2)])
            .unwrap_err()
            .code,
        "type_mismatch"
    );
}

#[test]
fn replace_ok() {
    let r = reg();
    assert_eq!(
        r.call("replace", &[s("a-b-c"), s("-"), s("_")]).unwrap(),
        v_str("a_b_c".into())
    );
    // no occurrence -> unchanged
    assert_eq!(
        r.call("replace", &[s("abc"), s("z"), s("_")]).unwrap(),
        v_str("abc".into())
    );
}

#[test]
fn split_ok_and_empty_sep() {
    let r = reg();
    assert_eq!(
        r.call("split", &[s("a,b,c"), s(",")]).unwrap(),
        v_list(vec![s("a"), s("b"), s("c")])
    );
    // empty separator -> empty
    assert_eq!(
        r.call("split", &[s("abc"), s("")]).unwrap_err().code,
        "empty"
    );
}

#[test]
fn starts_ends_contains() {
    let r = reg();
    assert_eq!(
        r.call("starts_with", &[s("hello"), s("he")]).unwrap(),
        v_bool(true)
    );
    assert_eq!(
        r.call("ends_with", &[s("hello"), s("lo")]).unwrap(),
        v_bool(true)
    );
    assert_eq!(
        r.call("contains", &[s("hello"), s("ell")]).unwrap(),
        v_bool(true)
    );
    assert_eq!(
        r.call("contains", &[s("hello"), s("zz")]).unwrap(),
        v_bool(false)
    );
}

#[test]
fn index_of_found_and_missing() {
    let r = reg();
    // char index, accounting for a multibyte prefix
    assert_eq!(r.call("index_of", &[s("éxy"), s("y")]).unwrap(), v_int(2));
    assert_eq!(r.call("index_of", &[s("abc"), s("z")]).unwrap(), v_int(-1));
}

#[test]
fn repeat_ok_and_neg() {
    let r = reg();
    assert_eq!(
        r.call("repeat", &[s("ab"), QueryValue::Int(3)]).unwrap(),
        v_str("ababab".into())
    );
    assert_eq!(
        r.call("repeat", &[s("ab"), QueryValue::Int(-1)])
            .unwrap_err()
            .code,
        "out_of_range"
    );
}

#[test]
fn reverse_ok() {
    let r = reg();
    assert_eq!(r.call("reverse", &[s("abc")]).unwrap(), v_str("cba".into()));
    // unicode-scalar reversal
    assert_eq!(r.call("reverse", &[s("áb")]).unwrap(), v_str("bá".into()));
}

#[test]
fn pad_left_right_and_err() {
    let r = reg();
    assert_eq!(
        r.call("pad_left", &[s("7"), QueryValue::Int(3), s("0")])
            .unwrap(),
        v_str("007".into())
    );
    assert_eq!(
        r.call("pad_right", &[s("7"), QueryValue::Int(3), s("0")])
            .unwrap(),
        v_str("700".into())
    );
    // already wide enough -> unchanged
    assert_eq!(
        r.call("pad_left", &[s("abcd"), QueryValue::Int(2), s("0")])
            .unwrap(),
        v_str("abcd".into())
    );
    // multi-char pad -> bad_pad
    assert_eq!(
        r.call("pad_left", &[s("7"), QueryValue::Int(3), s("ab")])
            .unwrap_err()
            .code,
        "bad_pad"
    );
    // negative length -> out_of_range
    assert_eq!(
        r.call("pad_right", &[s("7"), QueryValue::Int(-1), s("0")])
            .unwrap_err()
            .code,
        "out_of_range"
    );
}

#[test]
fn is_reg_match_and_bad_regex() {
    let r = reg();
    assert_eq!(
        r.call("is_reg_match", &[s("abc123"), s(r"\d+")]).unwrap(),
        v_bool(true)
    );
    assert_eq!(
        r.call("is_reg_match", &[s("abc"), s(r"\d+")]).unwrap(),
        v_bool(false)
    );
    // invalid pattern -> bad_regex
    assert_eq!(
        r.call("is_reg_match", &[s("abc"), s("(")])
            .unwrap_err()
            .code,
        "bad_regex"
    );
}

#[test]
fn reg_query_and_no_match() {
    let r = reg();
    assert_eq!(
        r.call("reg_query", &[s("id=42;x"), s(r"\d+")]).unwrap(),
        v_str("42".into())
    );
    assert_eq!(
        r.call("reg_query", &[s("abc"), s(r"\d+")])
            .unwrap_err()
            .code,
        "no_match"
    );
}

#[test]
fn reg_query_all_ok() {
    let r = reg();
    assert_eq!(
        r.call("reg_query_all", &[s("a1b22c333"), s(r"\d+")])
            .unwrap(),
        v_list(vec![s("1"), s("22"), s("333")])
    );
    // no matches -> empty list
    assert_eq!(
        r.call("reg_query_all", &[s("abc"), s(r"\d+")]).unwrap(),
        v_list(vec![])
    );
}

#[test]
fn reg_captures_groups_and_no_match() {
    let r = reg();
    assert_eq!(
        r.call("reg_captures", &[s("2024-06"), s(r"(\d+)-(\d+)")])
            .unwrap(),
        v_list(vec![s("2024-06"), s("2024"), s("06")])
    );
    assert_eq!(
        r.call("reg_captures", &[s("xx"), s(r"(\d+)")])
            .unwrap_err()
            .code,
        "no_match"
    );
}

#[test]
fn reg_replace_ok() {
    let r = reg();
    assert_eq!(
        r.call("reg_replace", &[s("a1b2"), s(r"\d"), s("#")])
            .unwrap(),
        v_str("a#b#".into())
    );
    // bad pattern -> bad_regex
    assert_eq!(
        r.call("reg_replace", &[s("a"), s("["), s("#")])
            .unwrap_err()
            .code,
        "bad_regex"
    );
}

#[test]
fn reg_split_ok() {
    let r = reg();
    assert_eq!(
        r.call("reg_split", &[s("a1b22c"), s(r"\d+")]).unwrap(),
        v_list(vec![s("a"), s("b"), s("c")])
    );
}

#[test]
fn reg_count_ok() {
    let r = reg();
    assert_eq!(
        r.call("reg_count", &[s("a1b22c333"), s(r"\d+")]).unwrap(),
        v_int(3)
    );
    assert_eq!(
        r.call("reg_count", &[s("abc"), s(r"\d+")]).unwrap(),
        v_int(0)
    );
}

#[test]
fn reg_find_index_found_and_missing() {
    let r = reg();
    // char index of first match start, after a multibyte prefix
    assert_eq!(
        r.call("reg_find_index", &[s("é12"), s(r"\d+")]).unwrap(),
        v_int(1)
    );
    assert_eq!(
        r.call("reg_find_index", &[s("abc"), s(r"\d+")]).unwrap(),
        v_int(-1)
    );
}

// -------------------------------------------------------------------------
// RV-FUNCLIB-CDACB2E5 — repeat/pad outputs are byte-capped before allocation
// (amplification via an attacker-controlled size is rejected, not built).
// -------------------------------------------------------------------------

#[test]
fn rv_funclib_cdacb2e5_repeat_pad_output_capped() {
    let r = reg();
    // repeat above the 1 MiB output ceiling is rejected before allocation.
    assert_eq!(
        r.call("repeat", &[s("ab"), QueryValue::Int(1 << 21)])
            .unwrap_err()
            .code,
        "out_of_range"
    );
    // Sizes within the cap still work.
    assert_eq!(
        r.call("repeat", &[s("ab"), QueryValue::Int(4)]).unwrap(),
        v_str("abababab".into())
    );
    // pad beyond the ceiling is rejected on both sides.
    assert_eq!(
        r.call("pad_left", &[s("x"), QueryValue::Int(1 << 21), s("0")])
            .unwrap_err()
            .code,
        "out_of_range"
    );
    assert_eq!(
        r.call("pad_right", &[s("x"), QueryValue::Int(1 << 21), s("0")])
            .unwrap_err()
            .code,
        "out_of_range"
    );
    assert_eq!(
        r.call("pad_left", &[s("7"), QueryValue::Int(3), s("0")])
            .unwrap(),
        v_str("007".into())
    );
    // Boundary: a 600_000-char ASCII input padded by ONE char to 600_001
    // total bytes is just under the 1 MiB cap and must succeed. The old
    // guard computed `target * ch.len_utf8() + s.len()` (600_001 pad chars
    // PLUS the input) and spuriously rejected this exact case.
    let big = "a".repeat(600_000);
    assert_eq!(
        r.call("pad_right", &[s(&big), QueryValue::Int(600_001), s("x")])
            .unwrap(),
        v_str(format!("{big}x"))
    );
}

// RV-FUNCLIB-64320F3C — a full regex cache replaces one entry: it is neither
// cleared as a whole nor closed for new patterns.
// -------------------------------------------------------------------------

#[test]
fn rv_funclib_64320f3c_a_full_regex_cache_stays_full_and_open() {
    use_pattern("early_64320f3c_[a-z]+");
    for i in 0..400 {
        let pat = format!("flood_{i}_64320f3c_[a-z]");
        assert!(regex_cache::compile(&pat).is_ok());
        assert!(
            regex_cache::is_cached(&pat),
            "pattern {i} was refused by a full cache"
        );
    }
    let cached = regex_cache::cached_patterns();
    assert!(
        (32..=256).contains(&cached),
        "{cached} patterns after a flood of 400"
    );
    // A pattern that had to go is cached again with its next use.
    use_pattern("early_64320f3c_[a-z]+");
}

fn use_pattern(pat: &str) {
    assert_eq!(
        reg().call("is_reg_match", &[s("x"), s(pat)]).unwrap(),
        v_bool(false)
    );
    assert!(
        regex_cache::is_cached(pat),
        "compiling via a scalar must populate the shared cache"
    );
}

#[test]
fn an_oversized_pattern_is_refused() {
    for pat in ["a".repeat(64 * 1024 + 1), r"(\w{100}){100}".to_string()] {
        assert!(regex_cache::compile(&pat).is_err());
    }
}

/// Short arguments can name a result of terabytes: it is refused by its size,
/// before it is built.
#[test]
fn a_text_too_long_to_build_is_refused() {
    let r = reg();
    let long = "a".repeat(4 << 20);
    let refused = |name: &str, args: &[QueryValue]| {
        assert_eq!(
            r.call(name, args).unwrap_err().code,
            "out_of_range",
            "{name}"
        );
    };
    refused("replace", &[s(&long), s("a"), s(&long)]);
    refused("replace", &[s(&long), s(""), s("0123456789")]);
    refused("reg_replace", &[s(&long), s("a"), s(&long)]);
    refused(
        "reg_replace",
        &[s(&long), s("a+"), s(&"$0".repeat(1 << 20))],
    );
    let many: Vec<_> = (0..5).map(|_| s(&long)).collect();
    refused("concat", &many);
}

#[test]
fn bounded_replacements_keep_their_results() {
    let r = reg();
    let call = |name: &str, args: &[&str]| {
        let args: Vec<_> = args.iter().map(|a| s(a)).collect();
        r.call(name, &args).unwrap()
    };
    assert_eq!(call("replace", &["ab", "", "-"]), s("-a-b-"));
    assert_eq!(call("replace", &["aXbX", "X", "yy"]), s("ayybyy"));
    for (text, pattern, replacement) in [
        ("2026-12-24", r"(\d+)-(\d+)-(\d+)", "$3.$2.$1"),
        ("a1b22c", r"(?P<n>\d+)", "<${n}>$$"),
        ("abc", "", "-"),
        ("none", "x", "y"),
        ("aaa", "a", ""),
    ] {
        let expected = regex::Regex::new(pattern)
            .unwrap()
            .replace_all(text, replacement)
            .into_owned();
        assert_eq!(
            call("reg_replace", &[text, pattern, replacement]),
            s(&expected)
        );
    }
}
