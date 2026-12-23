//! The string operations of the language (`+`, `len`, `s[i]`, `slice`) run
//! against Rust's `char` iterator, over fixed and seeded random UTF-8.

use shamir_types::types::value::QueryValue;

use super::support::{answer, assert_compute, call, int, load, load_with, text, Prng};
use crate::{FunctionError, WasmLimits};

const MIB: usize = 1 << 20;
/// One, two, three and four byte characters, combining marks and a NUL.
const ALPHABET: [&str; 12] = [
    "a",
    "Z",
    " ",
    "\0",
    "é",
    "ß",
    "\u{301}",
    "\u{20dd}",
    "中",
    "€",
    "🦀",
    "\u{10ffff}",
];

fn random_text(prng: &mut Prng, max_chars: u64) -> String {
    let length = prng.below(max_chars + 1);
    (0..length)
        .map(|_| ALPHABET[prng.below(ALPHABET.len() as u64) as usize])
        .collect()
}

fn vectors() -> Vec<String> {
    let mut vectors: Vec<String> = [
        "",
        "a",
        "é",
        "e\u{301}",
        "🦀",
        "a🦀é中",
        "\u{301}\u{301}",
        "12345678",
        "123456789",
    ]
    .map(str::to_string)
    .to_vec();
    let mut prng = Prng(0x5eed_1234_abcd_0010);
    for _ in 0..32 {
        vectors.push(random_text(&mut prng, 24));
    }
    vectors
}

#[tokio::test]
async fn concatenation_joins_strings_and_bytes() {
    let strings = load(
        "@entry scalar probe(a: string, b: string, c: string) -> string { return a + b + c; }",
    );
    let bytes =
        load("@entry scalar probe(a: bytes, b: bytes, c: bytes) -> bytes { return a + (b + c); }");
    let vectors = vectors();
    let mut prng = Prng(0x5eed_1234_abcd_0011);
    for a in &vectors {
        let b = &vectors[prng.below(vectors.len() as u64) as usize];
        let c = random_text(&mut prng, 9);
        let expected = format!("{a}{b}{c}");
        assert_eq!(
            answer(&strings, &[("a", text(a)), ("b", text(b)), ("c", text(&c))]).await,
            text(&expected),
            "{a:?} + {b:?} + {c:?}"
        );
        let bin = |value: &str| QueryValue::Bin(value.as_bytes().to_vec());
        assert_eq!(
            answer(&bytes, &[("a", bin(a)), ("b", bin(b)), ("c", bin(&c))]).await,
            bin(&expected),
            "bytes {a:?} + {b:?} + {c:?}"
        );
    }
}

#[tokio::test]
async fn len_and_indexing_count_code_points() {
    let len = load("@entry scalar probe(s: string) -> i32 { return len(s); }");
    let at = load("@entry scalar probe(s: string, i: i32) -> string { return s[i]; }");
    let joined =
        load("@entry scalar probe(s: string, i: i32) -> string { return (s + s)[i] + s[0i32]; }");
    for vector in vectors() {
        let chars: Vec<char> = vector.chars().collect();
        let count = chars.len() as i64;
        assert_eq!(
            answer(&len, &[("s", text(&vector))]).await,
            int(count),
            "len {vector:?}"
        );
        for (index, expected) in chars.iter().enumerate() {
            let args = [("s", text(&vector)), ("i", int(index as i64))];
            assert_eq!(
                answer(&at, &args).await,
                text(&expected.to_string()),
                "{vector:?}[{index}]"
            );
        }
        if let (Some(first), Some(last)) = (chars.first(), chars.last()) {
            let args = [("s", text(&vector)), ("i", int(2 * count - 1))];
            assert_eq!(
                answer(&joined, &args).await,
                text(&format!("{last}{first}")),
                "({vector:?} + itself)[last]"
            );
        }
        for index in [
            -1,
            count,
            count + 1,
            i64::from(i32::MIN),
            i64::from(i32::MAX),
        ] {
            let args = [("s", text(&vector)), ("i", int(index))];
            assert_compute(&at, &args, "bound").await;
        }
    }
}

#[tokio::test]
async fn slice_takes_code_points() {
    let slice =
        load("@entry scalar probe(s: string, a: i32, n: i32) -> string { return slice(s, a, n); }");
    let mut prng = Prng(0x5eed_1234_abcd_0012);
    for vector in vectors() {
        let count = vector.chars().count() as i64;
        let max = i64::from(i32::MAX);
        let random = (prng.below(12) as i64, prng.below(12) as i64);
        for (start, length) in [
            (0, 0),
            (0, count),
            (0, count + 1),
            (1, 2),
            (count, 1),
            (count + 1, 1),
            (max, max),
            (0, max),
            random,
        ] {
            let expected: String = vector
                .chars()
                .skip(start as usize)
                .take(length as usize)
                .collect();
            let args = [("s", text(&vector)), ("a", int(start)), ("n", int(length))];
            assert_eq!(
                answer(&slice, &args).await,
                text(&expected),
                "slice({vector:?}, {start}, {length})"
            );
        }
        for (start, length) in [(-1, 1), (0, -1), (i64::from(i32::MIN), 0)] {
            let args = [("s", text(&vector)), ("a", int(start)), ("n", int(length))];
            assert_compute(&slice, &args, "range").await;
        }
    }
}

#[tokio::test]
async fn a_one_mebibyte_string_is_counted_and_indexed() {
    let len = load("@entry scalar probe(s: string) -> i32 { return len(s); }");
    let at = load("@entry scalar probe(s: string, i: i32) -> string { return s[i]; }");
    let long = "é".repeat(MIB / 2);
    let count = (MIB / 2) as i64;
    assert_eq!(answer(&len, &[("s", text(&long))]).await, int(count));
    assert_eq!(
        answer(&at, &[("s", text(&long)), ("i", int(count - 1))]).await,
        text("é")
    );
    assert_compute(&at, &[("s", text(&long)), ("i", int(count))], "bound").await;
}

/// Doubles sixteen bytes `n` times, then appends `tail`.
const DOUBLING: &str = r#"@entry scalar probe(n: i64, tail: string) -> i32 {
  let s: string = "0123456789abcdef";
  for (i in 0..n) { s = s + s; }
  return len(s + tail);
}"#;

#[tokio::test]
async fn a_concatenation_is_bounded_at_one_mebibyte() {
    let strings = load(DOUBLING);
    let bytes = load(
        r#"@entry scalar probe(n: i64, tail: bytes) -> i32 {
          let s: bytes = b"0123456789abcdef";
          for (i in 0..n) { s = s + s; }
          return len(s + tail);
        }"#,
    );
    let bin = |value: &str| QueryValue::Bin(value.as_bytes().to_vec());
    for (tail, expected) in [("", Some(MIB as i64)), ("x", None)] {
        let string_args = [("n", int(16)), ("tail", text(tail))];
        let bytes_args = [("n", int(16)), ("tail", bin(tail))];
        match expected {
            Some(length) => {
                assert_eq!(answer(&strings, &string_args).await, int(length));
                assert_eq!(answer(&bytes, &bytes_args).await, int(length));
            }
            None => {
                assert_compute(&strings, &string_args, "size").await;
                assert_compute(&bytes, &bytes_args, "size").await;
            }
        }
    }
    let empty = load("@entry scalar probe(s: string) -> string { return s + s; }");
    assert_eq!(answer(&empty, &[("s", text(""))]).await, text(""));
}

#[tokio::test]
async fn the_work_of_a_concatenation_is_charged_to_fuel() {
    let function = load_with(
        r#"@entry scalar probe(n: i64) -> i64 {
          let s: string = "0123456789abcdef";
          for (i in 0..n) { s = s + s; }
          return n;
        }"#,
        WasmLimits {
            fuel: 2_000_000,
            ..WasmLimits::default()
        },
    );
    assert_eq!(answer(&function, &[("n", int(4))]).await, int(4));
    // two mebibytes copied cost more than the budget
    let error = call(&function, &[("n", int(16))])
        .await
        .expect_err("the copies are not free");
    assert!(matches!(error, FunctionError::FuelExhausted), "got {error}");
}

/// A builtin list result stays readable across later builtin calls and
/// concatenations.
#[tokio::test]
async fn split_results_survive_later_operations() {
    let function = load(
        r#"@entry scalar probe(s: string) -> string {
          let parts = strings::split(s, ",");
          let last = strings::upper(parts[len(parts) - 1i32]);
          let out: string = "";
          for (part in parts) { out = out + "[" + strings::trim(part) + "]"; }
          return out + parts[0i32] + last + slice(out, 1i32, 2i32);
        }"#,
    );
    assert_eq!(
        answer(&function, &[("s", text("é, 🦀 ,ab"))]).await,
        text("[é][🦀][ab]éABé]")
    );
}
