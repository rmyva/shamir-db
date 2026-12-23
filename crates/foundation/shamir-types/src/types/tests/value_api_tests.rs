use crate::types::common::{new_map, TMap};
use crate::types::value::LegacyPrefixed;
use crate::types::value::QueryValue;
use crate::types::value_error::ValueError;

// ── helpers ──────────────────────────────────────────────────────────────────

fn map(pairs: &[(&str, QueryValue)]) -> QueryValue {
    let mut m: TMap<String, QueryValue> = new_map();
    for (k, v) in pairs {
        m.insert((*k).to_owned(), v.clone());
    }
    QueryValue::Map(m)
}

// ── get_path ─────────────────────────────────────────────────────────────────

#[test]
fn get_path_hit_shallow() {
    let v = map(&[("name", QueryValue::Str("alice".into()))]);
    assert_eq!(v.get_path("name"), Some(&QueryValue::Str("alice".into())));
}

#[test]
fn get_path_hit_nested() {
    let inner = map(&[("city", QueryValue::Str("NY".into()))]);
    let v = map(&[("address", inner)]);
    assert_eq!(
        v.get_path("address.city"),
        Some(&QueryValue::Str("NY".into()))
    );
}

#[test]
fn get_path_miss_absent_key() {
    let v = map(&[("a", QueryValue::Int(1))]);
    assert_eq!(v.get_path("b"), None);
}

#[test]
fn get_path_miss_absent_nested_key() {
    let inner = map(&[("x", QueryValue::Int(1))]);
    let v = map(&[("a", inner)]);
    assert_eq!(v.get_path("a.y"), None);
}

#[test]
fn get_path_non_map_intermediate_returns_none() {
    // "a" is an Int, not a Map — descending further returns None.
    let v = map(&[("a", QueryValue::Int(42))]);
    assert_eq!(v.get_path("a.b"), None);
}

#[test]
fn get_path_triple_nesting() {
    let level3 = map(&[("val", QueryValue::Bool(true))]);
    let level2 = map(&[("c", level3)]);
    let level1 = map(&[("b", level2)]);
    let root = map(&[("a", level1)]);
    assert_eq!(root.get_path("a.b.c.val"), Some(&QueryValue::Bool(true)));
}

// ── get_path_mut ──────────────────────────────────────────────────────────────

#[test]
fn get_path_mut_hit_and_mutate() {
    let mut v = map(&[("score", QueryValue::Int(0))]);
    if let Some(node) = v.get_path_mut("score") {
        *node = QueryValue::Int(99);
    }
    assert_eq!(v.get_path("score"), Some(&QueryValue::Int(99)));
}

#[test]
fn get_path_mut_miss_returns_none() {
    let mut v = map(&[("a", QueryValue::Int(1))]);
    assert!(v.get_path_mut("missing").is_none());
}

#[test]
fn get_path_mut_non_map_intermediate_returns_none() {
    let mut v = map(&[("a", QueryValue::Str("leaf".into()))]);
    assert!(v.get_path_mut("a.child").is_none());
}

// ── set_path ──────────────────────────────────────────────────────────────────

#[test]
fn set_path_creates_leaf_in_existing_map() {
    let mut v = map(&[("x", QueryValue::Int(1))]);
    let prev = v.set_path("y", QueryValue::Str("new".into())).unwrap();
    assert_eq!(prev, None);
    assert_eq!(v.get_path("y"), Some(&QueryValue::Str("new".into())));
}

#[test]
fn set_path_returns_previous_value_on_overwrite() {
    let mut v = map(&[("k", QueryValue::Int(10))]);
    let prev = v.set_path("k", QueryValue::Int(20)).unwrap();
    assert_eq!(prev, Some(QueryValue::Int(10)));
    assert_eq!(v.get_path("k"), Some(&QueryValue::Int(20)));
}

#[test]
fn set_path_creates_intermediate_map_nodes() {
    let mut v = map(&[]);
    v.set_path("a.b.c", QueryValue::Bool(true)).unwrap();
    assert_eq!(v.get_path("a.b.c"), Some(&QueryValue::Bool(true)));
    // Intermediate "a" and "a.b" must be Maps.
    assert!(v.get_path("a").map(|n| n.is_map()).unwrap_or(false));
    assert!(v.get_path("a.b").map(|n| n.is_map()).unwrap_or(false));
}

#[test]
fn set_path_error_on_non_map_intermediate() {
    // "a" exists but is an Int, not a Map — set_path must error.
    let mut v = map(&[("a", QueryValue::Int(5))]);
    let result = v.set_path("a.b", QueryValue::Str("x".into()));
    assert!(
        matches!(result, Err(ValueError::NotAMap { .. })),
        "expected NotAMap, got {:?}",
        result
    );
}

#[test]
fn set_path_single_segment_on_non_map_root_errors() {
    // Root is an Int — cannot set a key on it.
    let mut v = QueryValue::Int(0);
    let result = v.set_path("k", QueryValue::Bool(false));
    assert!(
        matches!(result, Err(ValueError::NotAMap { .. })),
        "expected NotAMap, got {:?}",
        result
    );
}

#[test]
fn set_path_unicode_and_empty_segments_preserve_diagnostics() {
    for path in ["é.猫", ".é", "é..猫", "é.", "..é."] {
        let mut value = map(&[]);
        assert_eq!(value.set_path(path, QueryValue::Int(1)).unwrap(), None);
        assert_eq!(value.get_path(path), Some(&QueryValue::Int(1)));
    }

    for (path, blocked, expected) in [
        ("é.猫.x", "é", "é.猫"),
        (".é.x", "", "é"),
        ("é..猫", "é", "é."),
        ("é.", "é", "é."),
        ("..é.x", ".", "é"),
    ] {
        let mut value = map(&[]);
        value.set_path(blocked, QueryValue::Int(7)).unwrap();
        let err = value.set_path(path, QueryValue::Int(1)).unwrap_err();
        assert!(matches!(err, ValueError::NotAMap { path } if path == expected));
    }
}

// ── Index<&str> ───────────────────────────────────────────────────────────────
//
// The existing `impl Index<&str> for Value<String>` uses a sentinel-null
// strategy (returns &Null on miss / non-map) rather than panicking.  This is
// intentional: multiple engine call-sites rely on the silent-null behaviour
// (e.g. `record["name"].as_str()`).  The tests below document this contract.

#[test]
fn index_str_hit_returns_value() {
    let v = map(&[("age", QueryValue::Int(30))]);
    assert_eq!(v["age"], QueryValue::Int(30));
}

#[test]
fn index_str_miss_returns_null_sentinel() {
    let v = map(&[("a", QueryValue::Int(1))]);
    assert_eq!(v["missing"], QueryValue::Null);
}

#[test]
fn index_str_non_map_returns_null_sentinel() {
    let v = QueryValue::Int(42);
    assert_eq!(v["any"], QueryValue::Null);
}

// ── Index<usize> ──────────────────────────────────────────────────────────────

#[test]
fn index_usize_hit_returns_element() {
    let v = QueryValue::List(vec![QueryValue::Int(7), QueryValue::Bool(true)]);
    assert_eq!(v[0], QueryValue::Int(7));
    assert_eq!(v[1], QueryValue::Bool(true));
}

#[test]
fn index_usize_out_of_bounds_returns_null_sentinel() {
    let v = QueryValue::List(vec![QueryValue::Int(1)]);
    assert_eq!(v[99], QueryValue::Null);
}

#[test]
fn index_usize_non_list_returns_null_sentinel() {
    let v = QueryValue::Int(5);
    assert_eq!(v[0], QueryValue::Null);
}

// ── as_str_or / as_i64_or ────────────────────────────────────────────────────

#[test]
fn as_str_or_hit() {
    let v = QueryValue::Str("hello".into());
    assert_eq!(v.as_str_or("default"), "hello");
}

#[test]
fn as_str_or_miss_returns_default() {
    let v = QueryValue::Int(42);
    assert_eq!(v.as_str_or("fallback"), "fallback");
}

#[test]
fn as_str_or_null_returns_default() {
    let v = QueryValue::Null;
    assert_eq!(v.as_str_or("fb"), "fb");
}

#[test]
fn as_i64_or_hit() {
    let v = QueryValue::Int(-7);
    assert_eq!(v.as_i64_or(0), -7);
}

#[test]
fn as_i64_or_miss_returns_default() {
    let v = QueryValue::Str("x".into());
    assert_eq!(v.as_i64_or(42), 42);
}

#[test]
fn as_i64_or_null_returns_default() {
    let v = QueryValue::Null;
    assert_eq!(v.as_i64_or(99), 99);
}

// ── require_str ───────────────────────────────────────────────────────────────

#[test]
fn require_str_hit() {
    let v = QueryValue::Str("world".into());
    assert_eq!(v.require_str("field").unwrap(), "world");
}

#[test]
fn require_str_wrong_type_returns_type_mismatch() {
    let v = QueryValue::Int(1);
    let err = v.require_str("user.age").unwrap_err();
    assert!(
        matches!(&err, ValueError::TypeMismatch { path, expected, got }
            if path == "user.age" && *expected == "str" && *got == "int"),
        "unexpected error variant: {:?}",
        err
    );
}

#[test]
fn require_str_null_returns_type_mismatch() {
    let v = QueryValue::Null;
    let err = v.require_str("x").unwrap_err();
    assert!(matches!(err, ValueError::TypeMismatch { got, .. } if got == "null"));
}

// ── ValueError display ────────────────────────────────────────────────────────

#[test]
fn value_error_type_mismatch_display() {
    let e = ValueError::TypeMismatch {
        path: "user.name".into(),
        expected: "str",
        got: "int",
    };
    let msg = e.to_string();
    assert!(msg.contains("user.name"), "missing path in: {msg}");
    assert!(msg.contains("str"), "missing expected in: {msg}");
    assert!(msg.contains("int"), "missing got in: {msg}");
}

#[test]
fn value_error_not_a_map_display() {
    let e = ValueError::NotAMap {
        path: "root.leaf".into(),
    };
    let msg = e.to_string();
    assert!(msg.contains("root.leaf"), "missing path in: {msg}");
}

// ── RV-TYPES-313627EB: allocation oracle for set_path ───────────────────────

#[test]
fn rv_types_313627eb_set_path_successful_traversal_allocates_no_error_prefix() {
    // The pre-fix source (P2.md lines 6172-6178) unconditionally appended
    // every segment to a `walked: String`; this oracle compares the fixed
    // successful path with a faithful legacy negative control below. The
    // old path copies/extends the cumulative diagnostic string each segment;
    // this path should avoid all of that diagnostic-only work.
    let mut nested = map(&[("leaf", QueryValue::Int(0))]);
    for seg in ["h", "g", "f", "e", "d", "c", "b", "a"] {
        nested = map(&[(seg, nested)]);
    }

    // Nine path segments each call `segment.to_owned()` once; all maps
    // already exist and the leaf replacement does not grow a map. The fixed
    // budget is therefore <=9 allocations, derived from this source path
    // (not empirically observed). The legacy path below performs the same
    // operation plus the pre-fix diagnostic-prefix construction.
    let mut legacy_nested = nested.clone();
    let path = "a.b.c.d.e.f.g.h.leaf";
    let (allocs, prev) =
        crate::testing_alloc::count_allocations(|| nested.set_path(path, QueryValue::Int(2)));
    assert_eq!(prev.unwrap(), Some(QueryValue::Int(0)));
    assert!(
        allocs <= 9,
        "successful nine-segment set_path used {allocs} allocations (derived budget: 9)"
    );

    // Faithful full-operation negative control: reproduce the old prefix
    // building observed in P2.md, then call set_path on an independently
    // constructed identical value in the same measurement window.
    let (legacy_allocs, prev) = crate::testing_alloc::count_allocations(|| {
        legacy_walked_prefix(path);
        legacy_nested.set_path(path, QueryValue::Int(2))
    });
    assert_eq!(prev.unwrap(), Some(QueryValue::Int(0)));
    assert!(
        allocs < legacy_allocs,
        "fixed set_path allocations ({allocs}) must be below legacy full-operation allocations ({legacy_allocs})"
    );
}

/// Faithful allocation negative-control for the pre-fix `walked` prefix
/// operations observed in P2.md: push separator then push_str(segment) on
/// every segment, regardless of whether traversal succeeds.
fn legacy_walked_prefix(path: &str) {
    let mut walked = String::new();
    for segment in path.split('.') {
        if !walked.is_empty() {
            walked.push('.');
        }
        walked.push_str(segment);
        std::hint::black_box(&walked);
    }
}

// ── strict MessagePack decoding ──────────────────────────────────────────────
//
// Wire-shape tests (documented exception): mutated bytes of the real
// producer encoding pin the STRICT decode contract — trailing bytes and
// duplicate map keys must be typed decode refusals, never accepted.

/// One complete encoded value appended after the canonical encoding must be
/// a typed decode refusal, never accepted with trailing bytes ignored.
#[test]
fn query_value_trailing_bytes_are_refused() {
    let value = map(&[("stop", QueryValue::Bool(true))]);
    let bytes = QueryValue::to_bytes(&value).expect("encode");
    let trailer = QueryValue::to_bytes(&QueryValue::Null).expect("encode trailer");
    let mut mutated = bytes.to_vec();
    mutated.extend_from_slice(&trailer);
    assert!(
        QueryValue::from_bytes(&mutated).is_err(),
        "trailing bytes after a complete value were accepted"
    );
    // Control: the unmutated encoding still decodes.
    assert!(
        QueryValue::from_bytes(&bytes).is_ok(),
        "control: canonical encoding must keep decoding"
    );
}

/// A duplicated root map member, built by bumping the real fixmap header
/// and re-appending the producer-encoded pair, must be a typed decode
/// refusal; duplicates must never silently collapse or override.
#[test]
fn query_value_duplicate_root_member_is_refused() {
    let value = map(&[("a", QueryValue::Int(1)), ("b", QueryValue::Int(2))]);
    let bytes = QueryValue::to_bytes(&value).expect("encode");
    assert_eq!(bytes[0], 0x82, "producer map of 2 entries is a fixmap-2");
    // The last member pair is the fixstr-keyed ("b", 2) pair; copy it.
    let pair_start = bytes.len() - 3;
    assert_eq!(bytes[pair_start], 0xa1, "member key is a fixstr-1");
    assert_eq!(&bytes[pair_start + 1..pair_start + 2], b"b");
    let mut mutated = bytes.to_vec();
    mutated[0] = 0x83; // declare three members
    let pair = bytes[pair_start..].to_vec();
    mutated.extend_from_slice(&pair);
    assert!(
        QueryValue::from_bytes(&mutated).is_err(),
        "duplicate root map member was accepted"
    );
    // Control: the two-member encoding still decodes.
    assert!(
        QueryValue::from_bytes(&bytes).is_ok(),
        "control: canonical encoding must keep decoding"
    );
}

/// The legacy prefixed boundary is strict too: bytes appended after the
/// complete value are a typed decode refusal.
#[test]
fn legacy_prefixed_trailing_bytes_are_refused() {
    let value = map(&[("i:count", QueryValue::Int(7))]);
    let bytes = QueryValue::to_bytes(&value).expect("encode");
    let mut mutated = bytes.to_vec();
    mutated.push(0xc0); // complete standalone nil as trailing data
    assert!(
        LegacyPrefixed::from_bytes(&mutated).is_err(),
        "legacy boundary accepted trailing bytes"
    );
    // Control: the unmutated encoding still decodes.
    assert!(
        LegacyPrefixed::from_bytes(&bytes).is_ok(),
        "control: canonical encoding must keep decoding"
    );
}

/// The legacy prefixed boundary refuses duplicate real keys: two distinct
/// wire keys ("i:a", "u:a") whose typed prefixes strip to the same real
/// key "a" are a duplicate member and a typed decode refusal.
#[test]
fn legacy_prefixed_duplicate_real_key_is_refused() {
    let value = map(&[("i:a", QueryValue::Int(1)), ("u:a", QueryValue::Int(2))]);
    let bytes = QueryValue::to_bytes(&value).expect("encode");
    assert!(
        LegacyPrefixed::from_bytes(&bytes).is_err(),
        "legacy boundary accepted two members stripping to the same real key"
    );
    // Control: distinct real keys still decode.
    let distinct = map(&[("i:a", QueryValue::Int(1)), ("u:b", QueryValue::Int(2))]);
    let distinct_bytes = QueryValue::to_bytes(&distinct).expect("encode");
    assert!(
        LegacyPrefixed::from_bytes(&distinct_bytes).is_ok(),
        "control: distinct real keys must keep decoding"
    );
}
