//! Compiled modules against `ScalarRegistry::call`, over fixed vectors and a
//! seeded random set.

use std::sync::Arc;

use shamir_lang::{compile, CompileOptions};
use shamir_types::types::common::TMap;
use shamir_types::types::value::QueryValue;

use crate::builtin::builtin_scalars;
use crate::builtin::scalar_call::prepare_scalar;
use crate::{FnBatch, FnCtx, Params, ShamirFunction, WasmEngine, WasmFunction, WasmLimits};

const ALPHABET: [&str; 14] = [
    "a", "B", "z", " ", "0", "ß", "é", "İ", "Σ", "Ⱥ", "\u{301}", "🦀", "中", "\n",
];

/// Deterministic xorshift64*.
struct Prng(u64);

impl Prng {
    fn below(&mut self, bound: u64) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) % bound
    }

    fn text(&mut self, max_chars: u64) -> String {
        let length = self.below(max_chars + 1);
        (0..length)
            .map(|_| ALPHABET[self.below(ALPHABET.len() as u64) as usize])
            .collect()
    }
}

fn text_vectors() -> Vec<String> {
    let mut vectors: Vec<String> = [
        "",
        "a",
        "A",
        "Hello World",
        "ß ẞ",
        "İstanbul",
        "ȺȾ",
        "é",
        "e\u{301}",
        "🦀 Crab",
        "ǅ",
        "ΟΔΟΣ",
        "a\0b",
    ]
    .iter()
    .map(|text| (*text).to_string())
    .collect();
    // fixstr, str8, str16 and str32 headers
    for length in [31, 32, 255, 256, 65_535, 65_536] {
        vectors.push("Q".repeat(length));
    }
    let mut prng = Prng(0x5eed_1234_abcd_0001);
    for _ in 0..48 {
        vectors.push(prng.text(40));
    }
    vectors
}

fn load(engine: &Arc<WasmEngine>, source: &str) -> WasmFunction {
    let module = compile(source, &CompileOptions::default()).expect("fixture compiles");
    WasmFunction::from_binary(Arc::clone(engine), &module.wasm, WasmLimits::default())
        .expect("module loads")
}

fn text(value: &str) -> QueryValue {
    QueryValue::Str(value.to_string())
}

/// Runs the module and the registry on the same arguments and compares the
/// encoded results byte for byte, and the dispatch bytes exactly.
async fn agree(function: &WasmFunction, name: &str, args: &[(&str, QueryValue)]) {
    let values: Vec<QueryValue> = args.iter().map(|(_, value)| value.clone()).collect();
    let params: TMap<String, QueryValue> = args
        .iter()
        .map(|(key, value)| ((*key).to_string(), value.clone()))
        .collect();
    let expected = builtin_scalars().call(name, &values);
    let actual = function
        .call(&FnCtx::new(), &FnBatch::new(), &Params::from_map(params))
        .await;
    let encoded = QueryValue::List(values)
        .to_bytes()
        .expect("arguments encode");
    match (expected, actual) {
        (Ok(expected), Ok(actual)) => {
            let expected = expected.to_bytes().expect("result encodes");
            assert_eq!(
                actual.to_bytes().expect("result encodes"),
                expected,
                "{name}({args:?})"
            );
            let direct = prepare_scalar(name.as_bytes(), &encoded)
                .and_then(|call| call.run())
                .expect("dispatch succeeds");
            assert_eq!(direct, expected, "{name}({args:?})");
        }
        (Err(expected), Err(actual)) => {
            let marker = format!("guest invalid argument: {name}: {}", expected.code);
            assert!(
                actual.to_string().contains(&marker),
                "{name}({args:?}): {actual}"
            );
        }
        (expected, actual) => panic!("{name}({args:?}): {expected:?} against {actual:?}"),
    }
}

#[tokio::test]
async fn one_string_functions_agree_with_the_registry() {
    let engine = Arc::new(WasmEngine::new().expect("engine"));
    let lower = load(
        &engine,
        "@entry scalar probe(s: string) -> string { return strings::lower(s); }",
    );
    let length = load(
        &engine,
        "@entry scalar probe(s: string) -> i64 { return strings::byte_length(s); }",
    );
    for vector in text_vectors() {
        agree(&lower, "strings/lower", &[("s", text(&vector))]).await;
        agree(&length, "strings/byte_length", &[("s", text(&vector))]).await;
    }
}

#[tokio::test]
async fn contains_agrees_with_the_registry() {
    let engine = Arc::new(WasmEngine::new().expect("engine"));
    let contains = load(
        &engine,
        "@entry scalar probe(s: string, t: string) -> bool { return strings::contains(s, t); }",
    );
    let mut prng = Prng(0x5eed_1234_abcd_0002);
    for vector in text_vectors() {
        // a random needle, and a prefix that must be found
        let prefix: String = vector.chars().take(3).collect();
        for needle in [prng.text(2), prefix] {
            agree(
                &contains,
                "strings/contains",
                &[("s", text(&vector)), ("t", text(&needle))],
            )
            .await;
        }
    }
}

#[tokio::test]
async fn repeat_agrees_with_the_registry() {
    let engine = Arc::new(WasmEngine::new().expect("engine"));
    let repeat = load(
        &engine,
        "@entry scalar probe(s: string, n: i64) -> string { return strings::repeat(s, n); }",
    );
    let mut prng = Prng(0x5eed_1234_abcd_0003);
    let mut cases = vec![
        (String::new(), 0),
        (String::new(), i64::MAX),
        ("a".to_string(), -1),
        ("a".to_string(), i64::MIN),
        ("ab".to_string(), i64::MAX),
        ("é".to_string(), 200),
    ];
    for _ in 0..48 {
        cases.push((prng.text(8), prng.below(40) as i64));
    }
    for (vector, count) in cases {
        agree(
            &repeat,
            "strings/repeat",
            &[("s", text(&vector)), ("n", QueryValue::Int(count))],
        )
        .await;
    }
}

/// A builtin reply is decoded without disturbing values already held: entry
/// parameters, list items and earlier builtin results stay readable.
#[tokio::test]
async fn values_survive_later_builtin_calls() {
    let engine = Arc::new(WasmEngine::new().expect("engine"));
    let function = load(
        &engine,
        "@entry scalar probe(s: string, names: [string]) -> string {
           let low = strings::lower(s);
           let total: i64 = 0;
           for (name in names) {
             total = total + strings::byte_length(strings::lower(name));
           }
           if (strings::contains(low, \"ab\") && total == 5) {
             return strings::contains(s, \"AB\") ? s : low;
           }
           return strings::repeat(low, total);
         }",
    );
    let names = QueryValue::List(vec![text("CD"), text("efg")]);
    for (input, expected) in [("xABx", "xABx"), ("xaBx", "xabx"), ("Q", "qqqqq")] {
        let params: TMap<String, QueryValue> = [
            ("s".to_string(), text(input)),
            ("names".to_string(), names.clone()),
        ]
        .into_iter()
        .collect();
        let result = function
            .call(&FnCtx::new(), &FnBatch::new(), &Params::from_map(params))
            .await
            .expect("call succeeds");
        assert_eq!(result, text(expected), "{input}");
    }
}

fn int(value: i64) -> QueryValue {
    QueryValue::Int(value)
}

#[tokio::test]
async fn one_string_wave_functions_agree_with_the_registry() {
    let engine = Arc::new(WasmEngine::new().expect("engine"));
    let results = [
        ("upper", "string"),
        ("trim", "string"),
        ("ltrim", "string"),
        ("rtrim", "string"),
        ("reverse", "string"),
        ("length", "i64"),
    ];
    let mut vectors = text_vectors();
    for extra in [
        " \t padded \u{a0}\u{2003} ",
        "\u{390}\u{3b0}\u{fb00}",
        "a\u{301}\u{327}",
        "\u{10ffff}\u{10000}",
    ] {
        vectors.push(extra.to_string());
    }
    for (plain, result) in results {
        let function = load(
            &engine,
            &format!(
                "@entry scalar probe(s: string) -> {result} {{ return strings::{plain}(s); }}"
            ),
        );
        for vector in &vectors {
            agree(
                &function,
                &format!("strings/{plain}"),
                &[("s", text(vector))],
            )
            .await;
        }
    }
}

#[tokio::test]
async fn two_string_wave_functions_agree_with_the_registry() {
    let engine = Arc::new(WasmEngine::new().expect("engine"));
    let results = [
        ("split", "[string]"),
        ("starts_with", "bool"),
        ("ends_with", "bool"),
        ("index_of", "i64"),
    ];
    let mut prng = Prng(0x5eed_1234_abcd_0004);
    let mut cases = Vec::new();
    for vector in text_vectors() {
        let chars: Vec<char> = vector.chars().collect();
        let prefix: String = chars.iter().take(2).collect();
        let suffix: String = chars[chars.len().saturating_sub(2)..].iter().collect();
        for needle in [String::new(), prng.text(2), prefix, suffix] {
            cases.push((vector.clone(), needle));
        }
    }
    for (plain, result) in results {
        let function = load(
            &engine,
            &format!(
                "@entry scalar probe(s: string, t: string) -> {result} {{ return strings::{plain}(s, t); }}"
            ),
        );
        for (vector, needle) in &cases {
            agree(
                &function,
                &format!("strings/{plain}"),
                &[("s", text(vector)), ("t", text(needle))],
            )
            .await;
        }
    }
}

#[tokio::test]
async fn replace_agrees_with_the_registry() {
    let engine = Arc::new(WasmEngine::new().expect("engine"));
    let replace = load(
        &engine,
        "@entry scalar probe(s: string, f: string, t: string) -> string { return strings::replace(s, f, t); }",
    );
    let mut prng = Prng(0x5eed_1234_abcd_0005);
    for vector in text_vectors() {
        let prefix: String = vector.chars().take(1).collect();
        // an empty pattern matches between every two characters
        for from in [String::new(), prefix, prng.text(2)] {
            agree(
                &replace,
                "strings/replace",
                &[
                    ("s", text(&vector)),
                    ("f", text(&from)),
                    ("t", text(&prng.text(3))),
                ],
            )
            .await;
        }
    }
}

#[tokio::test]
async fn substring_and_padding_agree_with_the_registry() {
    let engine = Arc::new(WasmEngine::new().expect("engine"));
    let substring = load(
        &engine,
        "@entry scalar probe(s: string, a: i64, n: i64) -> string { return strings::substring(s, a, n); }",
    );
    let pad_left = load(
        &engine,
        "@entry scalar probe(s: string, n: i64, c: string) -> string { return strings::pad_left(s, n, c); }",
    );
    let pad_right = load(
        &engine,
        "@entry scalar probe(s: string, n: i64, c: string) -> string { return strings::pad_right(s, n, c); }",
    );
    let mut prng = Prng(0x5eed_1234_abcd_0006);
    for vector in text_vectors() {
        let count = vector.chars().count() as i64;
        for (start, length) in [
            (0, 0),
            (0, count),
            (1, 3),
            (count, 1),
            (count + 1, 2),
            (0, i64::MAX),
            (-1, 1),
            (1, -1),
            (prng.below(20) as i64, prng.below(20) as i64),
        ] {
            agree(
                &substring,
                "strings/substring",
                &[("s", text(&vector)), ("a", int(start)), ("n", int(length))],
            )
            .await;
        }
        // the long vectors pin the header widths above; padding them adds
        // nothing but run time
        if count > 1_000 {
            continue;
        }
        for width in [-1, 0, count, count + 5] {
            for pad in ["x", "\u{e9}", "\u{1f980}", "", "ab"] {
                agree(
                    &pad_left,
                    "strings/pad_left",
                    &[("s", text(&vector)), ("n", int(width)), ("c", text(pad))],
                )
                .await;
                agree(
                    &pad_right,
                    "strings/pad_right",
                    &[("s", text(&vector)), ("n", int(width)), ("c", text(pad))],
                )
                .await;
            }
        }
    }
}

#[tokio::test]
async fn concat_agrees_with_the_registry() {
    let engine = Arc::new(WasmEngine::new().expect("engine"));
    let one = load(
        &engine,
        "@entry scalar probe(a: string) -> string { return strings::concat(a); }",
    );
    let three = load(
        &engine,
        "@entry scalar probe(a: string, b: string, c: string) -> string { return strings::concat(a, b, c); }",
    );
    let mut prng = Prng(0x5eed_1234_abcd_0007);
    for vector in text_vectors() {
        agree(&one, "strings/concat", &[("a", text(&vector))]).await;
        agree(
            &three,
            "strings/concat",
            &[
                ("a", text(&prng.text(8))),
                ("b", text(&vector)),
                ("c", text(&prng.text(8))),
            ],
        )
        .await;
    }
}

#[tokio::test]
async fn format_predicates_agree_with_the_registry() {
    let engine = Arc::new(WasmEngine::new().expect("engine"));
    let mut prng = Prng(0x5eed_1234_abcd_0008);
    let mut vectors = text_vectors();
    vectors.extend(
        [
            "a.b+c@example.co",
            "a@b.c",
            "a@@example.com",
            "a@example.com\n",
            "https://example.com/a?b#c",
            "http://\u{2003}",
            "ftp://example.com",
            "123e4567-e89b-12d3-a456-426614174000",
            "123E4567-E89B-12D3-A456-42661417400",
            "255.255.255.255",
            "256.0.0.1",
            "01.2.3.4",
            "+15551234567",
            "+05551234567",
            "1234567890123456",
        ]
        .map(str::to_string),
    );
    vectors.push(format!("{}@{}.com", "a".repeat(5_000), "b".repeat(5_000)));
    for _ in 0..32 {
        vectors.push(format!(
            "{}@{}.{}",
            prng.text(4),
            prng.text(4),
            prng.text(3)
        ));
    }
    for plain in ["is_email", "is_url", "is_uuid", "is_ipv4", "is_phone"] {
        let function = load(
            &engine,
            &format!("@entry scalar probe(s: string) -> bool {{ return validate::{plain}(s); }}"),
        );
        for vector in &vectors {
            agree(
                &function,
                &format!("validate/{plain}"),
                &[("s", text(vector))],
            )
            .await;
        }
    }
}
