//! `map`, `filter`, `fold` and `sort_by` with their lambdas, and lists grown
//! by `push`, run against Rust iterators over fixed and seeded data.

use std::sync::Arc;

use shamir_lang::{compile, CompileOptions};
use shamir_types::types::common::new_map;
use shamir_types::types::value::QueryValue;

use super::support::{answer, assert_compute, call, int, list, load, load_with, text, Prng};
use crate::{FunctionError, WasmEngine, WasmFunction, WasmLimits};

fn ints(values: &[i64]) -> QueryValue {
    list(values.iter().copied().map(int))
}

fn record(a: i64, b: &str) -> QueryValue {
    let mut map = new_map();
    map.insert("a".to_string(), int(a));
    map.insert("b".to_string(), text(b));
    QueryValue::Map(map)
}

/// Small numbers, the empty list first.
fn number_lists(prng: &mut Prng) -> Vec<Vec<i64>> {
    [0, 1, 2, 3, 7, 8, 33]
        .into_iter()
        .map(|length| (0..length).map(|_| prng.below(21) as i64 - 10).collect())
        .collect()
}

#[tokio::test]
async fn map_filter_and_fold_agree_with_iterators() {
    let function = load(
        "@entry scalar probe(xs: [i64], t: i64) -> [[i64]] {
           let flags: [bool] = map(xs, |x| x > t);
           let kept = filter(xs, |x| x > t);
           let halves: [f64] = map(xs, |x| to_f64_i64(x) / 2.0);
           let small: [i32] = map(xs, |x| to_i32(x));
           let nested: [[i64]] = map(xs, |x| [x, t]);
           let maybe: [i64?] = map(xs, |x| x > t ? x : null);
           let rebuilt = fold(xs, [t], |acc, x| push(acc, x));
           let last: i64? = fold(xs, null, |acc, x| x);
           return [
             map(xs, |x| x * 2),
             kept,
             [fold(xs, t, |acc, x| acc * 3 + x)],
             [to_i64(len(filter(flags, |f| f)))],
             [fold(halves, 0, |acc, h| acc + to_i64_f64(h * 2.0))],
             [fold(small, 0, |acc, s| acc + to_i64(s))],
             fold(nested, [0i64], |acc, pair| acc + pair),
             [fold(maybe, 0, |acc, m| is_null(m) ? acc : acc + unwrap(m))],
             rebuilt,
             [is_null(last) ? -1000 : unwrap(last)],
           ];
         }",
    );
    let mut prng = Prng(0x5eed_1234_abcd_0030);
    for xs in number_lists(&mut prng) {
        let t = prng.below(9) as i64 - 4;
        let kept: Vec<i64> = xs.iter().copied().filter(|x| *x > t).collect();
        let pairs: Vec<i64> = xs.iter().flat_map(|x| [*x, t]).collect();
        let expected = [
            xs.iter().map(|x| x * 2).collect(),
            kept.clone(),
            vec![xs
                .iter()
                .fold(t, |acc, x| acc.wrapping_mul(3).wrapping_add(*x))],
            vec![kept.len() as i64],
            vec![xs.iter().sum()],
            vec![xs.iter().sum()],
            [vec![0], pairs].concat(),
            vec![kept.iter().sum()],
            [vec![t], xs.clone()].concat(),
            vec![xs.last().copied().unwrap_or(-1000)],
        ];
        assert_eq!(
            answer(&function, &[("xs", ints(&xs)), ("t", int(t))]).await,
            list(expected.iter().map(|values: &Vec<i64>| ints(values))),
            "{xs:?} {t}"
        );
    }
}

#[tokio::test]
async fn strings_and_records_pass_through_lambdas() {
    let strings = load(
        r#"@entry scalar probe(words: [string], mark: string) -> [string] {
          let marked = map(words, |w| mark + strings::upper(w) + mark);
          let long = filter(marked, |w| len(w) > 2 * len(mark) + 1);
          return marked + long + [fold(words, "", |acc, w| acc + w)];
        }"#,
    );
    let records = load(
        "@entry scalar probe(rows: [{ a: i64, b: string }]) -> [{ a: i64, b: string }] {
           let bumped: [{ a: i64, b: string }] = map(rows, |r| { a: r.a + 1, b: r.b });
           return filter(bumped, |r| r.a > 3) + rows;
         }",
    );
    let words = ["", "a", "bb", "é", "🦀x", "straße"];
    let mut prng = Prng(0x5eed_1234_abcd_0031);
    for length in [0usize, 1, 4, 9] {
        let input: Vec<&str> = (0..length)
            .map(|_| words[prng.below(words.len() as u64) as usize])
            .collect();
        let marked: Vec<String> = input
            .iter()
            .map(|w| format!("|{}|", w.to_uppercase()))
            .collect();
        let mut expected = marked.clone();
        expected.extend(marked.iter().filter(|w| w.chars().count() > 3).cloned());
        expected.push(input.concat());
        let args = [
            ("words", list(input.iter().map(|w| text(w)))),
            ("mark", text("|")),
        ];
        assert_eq!(
            answer(&strings, &args).await,
            list(expected.iter().map(|w| text(w))),
            "{input:?}"
        );

        let rows: Vec<(i64, &str)> = input.iter().map(|w| (prng.below(8) as i64, *w)).collect();
        let as_list = |rows: &[(i64, &str)]| list(rows.iter().map(|(a, b)| record(*a, b)));
        let mut expected: Vec<(i64, &str)> = rows
            .iter()
            .map(|(a, b)| (a + 1, *b))
            .filter(|(a, _)| *a > 3)
            .collect();
        expected.extend(rows.iter().copied());
        assert_eq!(
            answer(&records, &[("rows", as_list(&rows))]).await,
            as_list(&expected),
            "{rows:?}"
        );
    }
}

#[tokio::test]
async fn lambdas_read_every_kind_of_capture() {
    let function = load(
        "@entry scalar probe(
             i: i32, n: i64, f: f64, b: bool, s: string, y: bytes,
             l: [i64], r: { k: i64 }, o: i64?
           ) -> [[i64]] {
           let base = n + 1;
           const k = r.k;
           let shifted = map(l, |e| e + n + base + k + to_i64(i));
           let signed = map(l, |e| b && f > 0.5 ? e : -e);
           let sized = map(l, |e| to_i64(len(s) + len(y)) + e);
           let offset = map(l, |e| is_null(o) ? e : e + unwrap(o));
           let weighed = map(l, |e| fold(l, 0, |acc, z| acc + z * e + base));
           let below: [i64] = [];
           for (w in l) { below = below + filter(l, |e| e < w); }
           let listed = map(l, |e| to_i64(len(l)) + e);
           return [shifted, signed, sized, offset, weighed, below, listed];
         }",
    );
    let mut prng = Prng(0x5eed_1234_abcd_0032);
    for l in number_lists(&mut prng) {
        let (i, n, k) = (
            prng.below(9) as i64 - 4,
            prng.below(100) as i64,
            prng.below(7) as i64,
        );
        let f = [0.25, 0.75][prng.below(2) as usize];
        let b = prng.below(2) == 0;
        let s = ["", "é🦀", "abc"][prng.below(3) as usize];
        let y = vec![7u8; prng.below(4) as usize];
        let o = (prng.below(2) == 0).then(|| prng.below(50) as i64);
        let base = n + 1;
        let mut r = new_map();
        r.insert("k".to_string(), int(k));
        let below: Vec<i64> = l
            .iter()
            .flat_map(|w| l.iter().copied().filter(move |e| e < w))
            .collect();
        let size = (s.chars().count() + y.len()) as i64;
        let expected: [Vec<i64>; 7] = [
            l.iter().map(|e| e + n + base + k + i).collect(),
            l.iter()
                .map(|e| if b && f > 0.5 { *e } else { -e })
                .collect(),
            l.iter().map(|e| size + e).collect(),
            l.iter().map(|e| e + o.unwrap_or(0)).collect(),
            l.iter()
                .map(|e| l.iter().fold(0, |acc, z| acc + z * e + base))
                .collect(),
            below,
            l.iter().map(|e| l.len() as i64 + e).collect(),
        ];
        let args = [
            ("i", int(i)),
            ("n", int(n)),
            ("f", QueryValue::F64(f)),
            ("b", QueryValue::Bool(b)),
            ("s", text(s)),
            ("y", QueryValue::Bin(y)),
            ("l", ints(&l)),
            ("r", QueryValue::Map(r)),
            ("o", o.map_or(QueryValue::Null, int)),
        ];
        assert_eq!(
            answer(&function, &args).await,
            list(expected.iter().map(|values| ints(values))),
            "{args:?}"
        );
    }
}

#[tokio::test]
async fn sort_by_is_a_stable_merge_sort() {
    let rows = load(
        "@entry scalar probe(rows: [{ a: i64, b: string }]) -> [{ a: i64, b: string }] {
           return sort_by(rows, |x, y| x.a < y.a ? -1 : (y.a < x.a ? 1 : 0));
         }",
    );
    let descending = load(
        "@entry scalar probe(xs: [i64]) -> [[i64]] {
           return [sort_by(xs, |a, b| a > b ? -1 : (b > a ? 1 : 0)), xs];
         }",
    );
    // no order satisfies this comparator; the result is fixed all the same
    let cyclic = load(
        "@entry scalar probe(xs: [i64]) -> [i64] {
           return sort_by(xs, |a, b| (a + 1) % 3 == b % 3 ? -1 : 1);
         }",
    );
    let mut prng = Prng(0x5eed_1234_abcd_0033);
    for length in [0usize, 1, 2, 3, 5, 16, 17, 100] {
        let keyed: Vec<(i64, String)> = (0..length)
            .map(|index| (prng.below(5) as i64, format!("r{index}")))
            .collect();
        let mut expected = keyed.clone();
        expected.sort_by_key(|(a, _)| *a);
        let as_list = |rows: &[(i64, String)]| list(rows.iter().map(|(a, b)| record(*a, b)));
        assert_eq!(
            answer(&rows, &[("rows", as_list(&keyed))]).await,
            as_list(&expected),
            "{keyed:?}"
        );

        let xs: Vec<i64> = (0..length).map(|_| prng.below(30) as i64).collect();
        let mut sorted = xs.clone();
        sorted.sort_unstable_by(|a, b| b.cmp(a));
        assert_eq!(
            answer(&descending, &[("xs", ints(&xs))]).await,
            list([ints(&sorted), ints(&xs)]),
            "{xs:?}"
        );

        let first = answer(&cyclic, &[("xs", ints(&xs))]).await;
        assert_eq!(answer(&cyclic, &[("xs", ints(&xs))]).await, first);
        let QueryValue::List(items) = first else {
            panic!("not a list");
        };
        let mut permuted: Vec<i64> = items
            .iter()
            .map(|item| match item {
                QueryValue::Int(value) => *value,
                other => panic!("not an integer: {other:?}"),
            })
            .collect();
        permuted.sort_unstable();
        sorted.sort_unstable();
        assert_eq!(permuted, sorted, "{xs:?}");
    }
}

#[tokio::test]
async fn sort_by_takes_at_most_a_hundred_thousand_elements() {
    let function = load(
        "@entry scalar probe() -> i32 {
           let xs: [i64] = [1];
           for (i in 0..17) { xs = xs + xs; }
           return len(sort_by(xs, |a, b| 0));
         }",
    );
    assert_compute(&function, &[], "size").await;
}

#[tokio::test]
async fn the_work_of_a_map_is_charged_to_fuel() {
    let function = load_with(
        "@entry scalar probe(rounds: i64) -> i64 {
           let xs: [i64] = [1];
           for (i in 0..13) { xs = xs + xs; }
           let total: i64 = 0;
           for (k in 0..rounds) { total = total + to_i64(len(map(xs, |x| x + 1))); }
           return total;
         }",
        WasmLimits {
            fuel: 5_000_000,
            ..WasmLimits::default()
        },
    );
    assert_eq!(answer(&function, &[("rounds", int(0))]).await, int(0));
    let error = call(&function, &[("rounds", int(100))])
        .await
        .expect_err("every element costs fuel");
    assert!(matches!(error, FunctionError::FuelExhausted), "got {error}");
}

/// Every version a `push` loop keeps still shows only its own elements.
#[tokio::test]
async fn push_never_changes_an_older_version() {
    let snapshots = load(
        "@entry scalar probe(n: i64) -> [[i64]] {
           let a: [i64] = [];
           let all: [[i64]] = [];
           for (i in 0..n) { a = push(a, i); all = push(all, a); }
           return all;
         }",
    );
    let expected = list((0..40i64).map(|last| list((0..=last).map(int))));
    assert_eq!(answer(&snapshots, &[("n", int(40))]).await, expected);

    let forks = load(
        "@entry scalar probe() -> [[i64]] {
           let a: [i64] = push(push([], 1), 2);
           let b = push(a, 3);
           let c = push(a, 4);
           let d = push(b, 5);
           let e = push(b, 6);
           let f = push(c, 7);
           let g = set_at(d, 0, 9);
           let h = push(g, 8);
           let mapped = map([10i64, 11], |x| push(b, x));
           return [a, b, c, d, e, f, g, h] + mapped;
         }",
    );
    let lists: [&[i64]; 10] = [
        &[1, 2],
        &[1, 2, 3],
        &[1, 2, 4],
        &[1, 2, 3, 5],
        &[1, 2, 3, 6],
        &[1, 2, 4, 7],
        &[9, 2, 3, 5],
        &[9, 2, 3, 5, 8],
        &[1, 2, 3, 10],
        &[1, 2, 3, 11],
    ];
    assert_eq!(
        answer(&forks, &[]).await,
        list(lists.iter().map(|values| ints(values)))
    );
}

/// Without spare capacity these appends copy about 20 GB of cells.
#[tokio::test]
async fn a_push_loop_allocates_in_proportion_to_its_length() {
    let function = load_with(
        "@entry scalar probe(n: i64) -> [i64] {
           let a: [i64] = [];
           for (i in 0..n) { a = push(a, i); }
           return [to_i64(len(a)), a[0], a[len(a) - 1i32], fold(a, 0, |sum, x| sum + x)];
         }",
        WasmLimits {
            max_memory_bytes: 40 * 1024 * 1024,
            ..WasmLimits::default()
        },
    );
    let n = 50_000;
    assert_eq!(
        answer(&function, &[("n", int(n))]).await,
        ints(&[n, 0, n - 1, n * (n - 1) / 2])
    );
}

/// A lambda in a recursive function counts against the recursion depth.
#[tokio::test]
async fn recursion_through_a_lambda_is_bounded() {
    let options = CompileOptions {
        allow_recursion: true,
        ..CompileOptions::default()
    };
    let module = compile(
        "fn depth(n: i64) -> i64 {
           if (n <= 0) { return 0; }
           return fold(map([n - 1], |m| depth(m)), 1, |a, x| a + x);
         }
         @entry scalar probe(n: i64) -> i64 { return depth(n); }",
        &options,
    )
    .expect("fixture compiles");
    let engine = Arc::new(WasmEngine::new().expect("engine"));
    let function = WasmFunction::from_binary(engine, &module.wasm, WasmLimits::default())
        .expect("module loads");
    assert_eq!(answer(&function, &[("n", int(40))]).await, int(40));
    assert_compute(&function, &[("n", int(100))], "call depth exceeded").await;
}
