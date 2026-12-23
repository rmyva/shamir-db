//! The list operations of the language (`+`, `push`, `slice`, `set_at`,
//! `reverse`, `sort`, `keys`) run against Rust's `Vec`, over fixed and seeded
//! data.

use shamir_types::types::common::new_map;
use shamir_types::types::value::QueryValue;

use super::support::{answer, assert_compute, call, int, list, load, load_with, text, Prng};
use crate::{FunctionError, WasmLimits};

/// The longest list `sort` takes.
const SORT_LIMIT: usize = 100_000;

fn record(a: i64, b: &str) -> QueryValue {
    let mut map = new_map();
    map.insert("a".to_string(), int(a));
    map.insert("b".to_string(), text(b));
    QueryValue::Map(map)
}

type Generator = fn(&mut Prng) -> QueryValue;

/// Element types with a generator of one value of each.
fn kinds() -> [(&'static str, Generator); 5] {
    [
        ("i64", |prng| {
            let edges = [i64::MIN, i64::MAX, 0, -1];
            match prng.below(3) {
                0 => int(edges[prng.below(4) as usize]),
                _ => int(prng.below(100) as i64 - 50),
            }
        }),
        ("string", |prng| {
            let words = ["", "a", "ab", "é", "e\u{301}", "🦀", "Z"];
            text(words[prng.below(7) as usize])
        }),
        ("[i64]", |prng| {
            let length = prng.below(3);
            list((0..length).map(|_| int(prng.below(10) as i64)))
        }),
        ("{ a: i64, b: string }", |prng| {
            record(
                prng.below(10) as i64,
                ["", "x", "中"][prng.below(3) as usize],
            )
        }),
        ("i64?", |prng| match prng.below(3) {
            0 => QueryValue::Null,
            _ => int(prng.below(10) as i64),
        }),
    ]
}

/// Lists of a few lengths, the empty one first.
fn lists(generate: Generator, prng: &mut Prng) -> Vec<Vec<QueryValue>> {
    [0, 0, 1, 2, 3, 5, 8, 17]
        .into_iter()
        .map(|length| (0..length).map(|_| generate(prng)).collect())
        .collect()
}

fn pairs(all: &[Vec<QueryValue>]) -> impl Iterator<Item = (&Vec<QueryValue>, &Vec<QueryValue>)> {
    all.iter().zip(all.iter().rev())
}

#[tokio::test]
async fn join_push_and_reverse_agree_with_vec() {
    let mut prng = Prng(0x5eed_1234_abcd_0020);
    for (ty, generate) in kinds() {
        let function = load(&format!(
            "@entry scalar probe(xs: [{ty}], ys: [{ty}], v: {ty}) -> [[{ty}]] {{
               return [xs + ys, push(xs, v), push(push(ys, v), v), reverse(xs), xs, ys];
             }}"
        ));
        let all = lists(generate, &mut prng);
        for (xs, ys) in pairs(&all) {
            let v = generate(&mut prng);
            let joined = [xs.clone(), ys.clone()].concat();
            let mut pushed = xs.clone();
            pushed.push(v.clone());
            let mut twice = ys.clone();
            twice.extend([v.clone(), v.clone()]);
            let reversed: Vec<QueryValue> = xs.iter().rev().cloned().collect();
            let expected = list(
                [joined, pushed, twice, reversed, xs.clone(), ys.clone()]
                    .into_iter()
                    .map(list),
            );
            let args = [("xs", list(xs.clone())), ("ys", list(ys.clone())), ("v", v)];
            assert_eq!(answer(&function, &args).await, expected, "{ty}: {args:?}");
        }
    }
}

#[tokio::test]
async fn slice_and_set_at_agree_with_vec() {
    let mut prng = Prng(0x5eed_1234_abcd_0021);
    for (ty, generate) in kinds() {
        let slice = load(&format!(
            "@entry scalar probe(xs: [{ty}], a: i32, n: i32) -> [{ty}] {{
               return slice(xs, a, n);
             }}"
        ));
        let set = load(&format!(
            "@entry scalar probe(xs: [{ty}], i: i32, v: {ty}) -> [[{ty}]] {{
               return [set_at(xs, i, v), xs];
             }}"
        ));
        let max = i64::from(i32::MAX);
        let min = i64::from(i32::MIN);
        for xs in lists(generate, &mut prng) {
            let count = xs.len() as i64;
            let random = (prng.below(10) as i64, prng.below(10) as i64);
            for (start, length) in [
                (0, 0),
                (0, count),
                (1, 2),
                (count, 1),
                (count + 1, 1),
                (max, max),
                (0, max),
                random,
            ] {
                let expected = list(
                    xs.iter()
                        .skip(start as usize)
                        .take(length as usize)
                        .cloned(),
                );
                let args = [
                    ("xs", list(xs.clone())),
                    ("a", int(start)),
                    ("n", int(length)),
                ];
                assert_eq!(answer(&slice, &args).await, expected, "{ty}: {args:?}");
            }
            for (start, length) in [(-1, 1), (0, -1), (min, 0), (0, min)] {
                let args = [
                    ("xs", list(xs.clone())),
                    ("a", int(start)),
                    ("n", int(length)),
                ];
                assert_compute(&slice, &args, "range").await;
            }
            for index in 0..xs.len() {
                let v = generate(&mut prng);
                let mut changed = xs.clone();
                changed[index] = v.clone();
                let args = [("xs", list(xs.clone())), ("i", int(index as i64)), ("v", v)];
                // the source list is unchanged
                let expected = list([list(changed), list(xs.clone())]);
                assert_eq!(answer(&set, &args).await, expected, "{ty}: {args:?}");
            }
            for index in [-1, count, min, max] {
                let args = [
                    ("xs", list(xs.clone())),
                    ("i", int(index)),
                    ("v", generate(&mut prng)),
                ];
                assert_compute(&set, &args, "bound").await;
            }
        }
    }
}

#[tokio::test]
async fn string_reverse_agrees_with_chars_and_funclib() {
    let function = load(
        "@entry scalar probe(s: string) -> [string] {
           return [reverse(s), strings::reverse(s)];
         }",
    );
    let alphabet = [
        "a",
        "Z",
        "\0",
        "é",
        "\u{301}",
        "中",
        "€",
        "🦀",
        "\u{10ffff}",
        "12345678",
    ];
    let mut prng = Prng(0x5eed_1234_abcd_0022);
    let mut vectors = vec![String::new(), "a".to_string(), "e\u{301}🦀".to_string()];
    for _ in 0..48 {
        let length = prng.below(20);
        vectors.push(
            (0..length)
                .map(|_| alphabet[prng.below(alphabet.len() as u64) as usize])
                .collect(),
        );
    }
    for vector in vectors {
        let reversed: String = vector.chars().rev().collect();
        let expected = list([text(&reversed), text(&reversed)]);
        assert_eq!(
            answer(&function, &[("s", text(&vector))]).await,
            expected,
            "{vector:?}"
        );
    }
}

#[tokio::test]
async fn sort_of_integers_and_strings_agrees_with_rust() {
    let small = load("@entry scalar probe(xs: [i32]) -> [i32] { return sort(xs); }");
    let wide = load("@entry scalar probe(xs: [i64]) -> [[i64]] { return [sort(xs), xs]; }");
    let words = load("@entry scalar probe(xs: [string]) -> [string] { return sort(xs); }");
    let mut prng = Prng(0x5eed_1234_abcd_0023);
    for length in [0usize, 1, 2, 3, 4, 7, 8, 9, 31, 64, 100, 257] {
        let numbers: Vec<i32> = (0..length)
            .map(|_| match prng.below(6) {
                0 => i32::MIN,
                1 => i32::MAX,
                _ => prng.below(40) as i32 - 20,
            })
            .collect();
        let mut sorted = numbers.clone();
        sorted.sort_unstable();
        let as_list = |values: &[i32]| list(values.iter().map(|value| int(i64::from(*value))));
        assert_eq!(
            answer(&small, &[("xs", as_list(&numbers))]).await,
            as_list(&sorted),
            "{numbers:?}"
        );

        let numbers: Vec<i64> = (0..length)
            .map(|_| match prng.below(6) {
                0 => i64::MIN,
                1 => i64::MAX,
                _ => prng.below(u64::MAX) as i64,
            })
            .collect();
        let mut sorted = numbers.clone();
        sorted.sort_unstable();
        let as_list = |values: &[i64]| list(values.iter().copied().map(int));
        assert_eq!(
            answer(&wide, &[("xs", as_list(&numbers))]).await,
            list([as_list(&sorted), as_list(&numbers)]),
            "{numbers:?}"
        );

        let strings: Vec<String> = (0..length)
            .map(|_| {
                let parts = ["", "a", "b", "A", "é", "e\u{301}", "🦀", "中"];
                let count = prng.below(4);
                (0..count)
                    .map(|_| parts[prng.below(parts.len() as u64) as usize])
                    .collect()
            })
            .collect();
        let mut sorted = strings.clone();
        sorted.sort();
        let as_list = |values: &[String]| list(values.iter().map(|value| text(value)));
        assert_eq!(
            answer(&words, &[("xs", as_list(&strings))]).await,
            as_list(&sorted),
            "{strings:?}"
        );
    }
}

#[tokio::test]
async fn sort_of_floats_puts_nan_last() {
    // a NaN that stayed among the first `len(xs)` elements would not encode
    let numbers = load(
        "@entry scalar probe(xs: [f64]) -> [f64] {
           let nan: f64 = 0.0 / 0.0;
           return slice(sort([nan] + xs + [nan]), 0, len(xs));
         }",
    );
    let tail = load(
        "@entry scalar probe(xs: [f64]) -> bool {
           let nan: f64 = 0.0 / 0.0;
           let s = sort(push([nan] + xs, nan));
           return s[len(xs)] != s[len(xs)] && s[len(xs) + 1i32] != s[len(xs) + 1i32];
         }",
    );
    let mut prng = Prng(0x5eed_1234_abcd_0024);
    for length in [0usize, 1, 2, 5, 16, 33] {
        let xs: Vec<f64> = (0..length)
            .map(|_| match prng.below(5) {
                0 => f64::MAX,
                1 => f64::MIN,
                _ => (prng.below(2_000) as f64 - 1_000.0) / 8.0,
            })
            .collect();
        let mut sorted = xs.clone();
        sorted.sort_by(f64::total_cmp);
        let as_list = |values: &[f64]| list(values.iter().copied().map(QueryValue::F64));
        assert_eq!(
            answer(&numbers, &[("xs", as_list(&xs))]).await,
            as_list(&sorted),
            "{xs:?}"
        );
        assert_eq!(
            answer(&tail, &[("xs", as_list(&xs))]).await,
            QueryValue::Bool(true),
            "{xs:?}"
        );
    }
}

#[tokio::test]
async fn keys_are_the_field_names_in_byte_order() {
    let function = load(
        "@entry scalar probe(r: { zeta: i64, alpha: string?, b: bool, a10: i64, a2: i64, B: i64 })
           -> [string] {
           return keys(r);
         }",
    );
    let mut fields = new_map();
    for name in ["zeta", "a10", "a2", "B"] {
        fields.insert(name.to_string(), int(1));
    }
    fields.insert("alpha".to_string(), QueryValue::Null);
    fields.insert("b".to_string(), QueryValue::Bool(true));
    let mut expected = ["zeta", "alpha", "b", "a10", "a2", "B"];
    expected.sort_unstable();
    assert_eq!(
        answer(&function, &[("r", QueryValue::Map(fields))]).await,
        list(expected.map(text))
    );

    // the argument is evaluated, not only its type read
    let optional =
        load("@entry scalar probe(r: { a: i64 }?) -> [string] { return keys(unwrap(r)); }");
    assert_compute(&optional, &[("r", QueryValue::Null)], "unwrap").await;
}

/// Lists a builtin returns take the list operations too.
#[tokio::test]
async fn split_results_take_list_operations() {
    let function = load(
        r#"@entry scalar probe(s: string) -> [string] {
          let parts = strings::split(s, ",");
          let changed = set_at(parts, 0, "z");
          return sort(push(parts, "m")) + reverse(slice(parts, 0, 2)) + changed;
        }"#,
    );
    assert_eq!(
        answer(&function, &[("s", text("c,a,b"))]).await,
        list(["a", "b", "c", "m", "a", "c", "z", "a", "b"].map(text))
    );
}

/// Doubles sixteen seed values to 65,536 and appends `extra` of them again.
const SORT_AT: &str = "@entry scalar probe(seed: [i64], extra: i32) -> [i64] {
  let xs: [i64] = seed;
  for (i in 0..12) { xs = xs + xs; }
  return sort(xs + slice(xs, 0, extra));
}";

fn seed() -> Vec<i64> {
    let mut prng = Prng(0x5eed_1234_abcd_0025);
    (0..16).map(|_| prng.below(1_000) as i64 - 500).collect()
}

#[tokio::test]
async fn sort_takes_at_most_a_hundred_thousand_elements() {
    let function = load(SORT_AT);
    let seed = seed();
    let extra = SORT_LIMIT - (seed.len() << 12);
    let args = |extra: usize| {
        [
            ("seed", list(seed.iter().copied().map(int))),
            ("extra", int(extra as i64)),
        ]
    };
    let mut expected: Vec<i64> = seed.iter().copied().cycle().take(SORT_LIMIT).collect();
    expected.sort_unstable();
    assert_eq!(
        answer(&function, &args(extra)).await,
        list(expected.into_iter().map(int))
    );
    assert_compute(&function, &args(extra + 1), "size").await;
}

#[tokio::test]
async fn the_work_of_a_sort_is_charged_to_fuel() {
    let function = load_with(
        "@entry scalar probe(seed: [i64], sorted: bool) -> i32 {
           let xs: [i64] = seed;
           for (i in 0..12) { xs = xs + xs; }
           if (sorted) { return len(sort(xs)); }
           return len(xs);
         }",
        WasmLimits {
            fuel: 20_000_000,
            ..WasmLimits::default()
        },
    );
    let args = |sorted: bool| {
        [
            ("seed", list(seed().into_iter().map(int))),
            ("sorted", QueryValue::Bool(sorted)),
        ]
    };
    assert_eq!(answer(&function, &args(false)).await, int(65_536));
    let error = call(&function, &args(true))
        .await
        .expect_err("the passes are not free");
    assert!(matches!(error, FunctionError::FuelExhausted), "got {error}");
}

/// A list that keeps doubling ends at the guest memory ceiling.
#[tokio::test]
async fn lists_stop_at_the_memory_ceiling() {
    let function = load(
        "@entry scalar probe(n: i64) -> i32 {
           let xs: [i64] = [0];
           for (i in 0..n) { xs = xs + xs; }
           return len(xs);
         }",
    );
    assert_eq!(answer(&function, &[("n", int(10))]).await, int(1_024));
    let error = call(&function, &[("n", int(30))])
        .await
        .expect_err("memory is bounded");
    assert!(
        matches!(&error, FunctionError::Compute(message)
            if message.contains("trap") && !message.contains("guest invalid argument")),
        "got {error}"
    );
}
