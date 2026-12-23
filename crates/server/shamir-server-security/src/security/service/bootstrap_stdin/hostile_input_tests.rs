//! Hostile-input lane for `read_password` (inventory row `server-security`
//! `bootstrap_stdin.rs:13`, lane `U`). Deterministic, std-only.
//!
//! Constraints stated up front:
//! * The error type is `anyhow::Error` (untyped). Refusals are checked by
//!   message fragment, not by an error kind; no typed error enum exists.
//! * No `#[global_allocator]` exists in this crate (searched), so none is
//!   added. The documented cap is enforced BEFORE any buffer growth:
//!   pre-sized `Vec::with_capacity(MAX_PASSWORD_BYTES + 2)`
//!   (bootstrap_stdin.rs:14), growth guard at bootstrap_stdin.rs:26/:32,
//!   final bound at bootstrap_stdin.rs:46. The 1 MiB refusal case below
//!   exercises that guard.
//! * The watchdog (2 s) fails a case by name + input hex. A CPU loop that
//!   never awaits CANNOT be preempted by it; the worker thread leaks.
//! * Inapplicable to this pure line reader: re-encode stability, inflated
//!   declared lengths/counts (no header), nesting depth (no recursion),
//!   dual-encoding finding (no encoder), observable published state after a
//!   refusal (the only state is the caller-owned reader position).
//! * Red oracle: same-reader reuse after an oversized-line refusal is a
//!   demonstrated source-level defect (the tail is misdelivered, not always
//!   re-refused); kept intentionally red below.

use std::io::{BufRead, BufReader, Cursor, Read};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use super::{read_password, MAX_PASSWORD_BYTES};

const WATCHDOG: Duration = Duration::from_secs(2);
const HEX_MAX: usize = 128;
const REPLACEMENT_BYTES: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];
const ACCEPTED_SEEDS: [&[u8]; 4] = [
    b"correct horse battery staple",
    b"p\xc3\xa5ss \xf0\x9f\x94\x90 word",
    b"\x00nul-ok",
    b"tab\tand spaces ",
];

fn hex(input: &[u8]) -> String {
    let bound = input.len().min(HEX_MAX);
    let mut out = String::with_capacity(bound * 3 + 1);
    for byte in &input[..bound] {
        out.push_str(&format!("{byte:02x} "));
    }
    if input.len() > bound {
        out.push_str("...");
    }
    out
}

/// Independent oracle for the documented line semantics.
fn oracle(input: &[u8]) -> Option<Vec<u8>> {
    let cut = input.iter().position(|&byte| byte == b'\n');
    let mut line = match cut {
        Some(index) => input[..=index].to_vec(),
        None => input.to_vec(),
    };
    if cut.is_some() {
        line.pop();
        if line.last() == Some(&b'\r') {
            line.pop();
        }
    }
    if line.is_empty() || line.len() > MAX_PASSWORD_BYTES {
        return None;
    }
    if std::str::from_utf8(&line).is_err() {
        return None;
    }
    Some(line)
}

fn with_watchdog<T: Send + 'static>(
    name: &str,
    input: &[u8],
    body: impl FnOnce() -> T + Send + 'static,
) -> T {
    let (tx, rx) = mpsc::channel();
    let spawned = thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(move || {
            let _ = tx.send(body());
        });
    if spawned.is_err() {
        panic!("case {name}: cannot spawn watchdog worker");
    }
    match rx.recv_timeout(WATCHDOG) {
        Ok(value) => value,
        Err(_) => panic!(
            "watchdog expired: case {name}; input hex {}; a CPU loop that never awaits cannot be preempted",
            hex(input)
        ),
    }
}

fn mutation_label(mutation: Option<(usize, u8)>) -> String {
    match mutation {
        Some((offset, byte)) => format!("offset={offset} byte={byte:02x}"),
        None => "offset=n/a byte=n/a".to_string(),
    }
}

/// Runs one case under the watchdog, asserts the oracle outcome, and checks
/// secret redaction on refusals.
fn assert_case(name: &str, input: Vec<u8>) {
    assert_case_meta(name, input, None);
}

fn assert_case_meta(name: &str, input: Vec<u8>, mutation: Option<(usize, u8)>) {
    let where_ = mutation_label(mutation);
    let expected = oracle(&input);
    let worker_input = input.clone();
    let first = with_watchdog(name, &input, move || {
        read_password(BufReader::new(Cursor::new(worker_input)))
    });
    match (first, expected) {
        (Ok(value), Some(expected_line)) => assert_eq!(
            &*value,
            &expected_line[..],
            "case {name}: {where_} wrong accepted value; input hex {}",
            hex(&input)
        ),
        (Ok(value), None) => panic!(
            "case {name}: {where_} accepted bytes the oracle refuses; value len {}; input hex {}",
            value.len(),
            hex(&input)
        ),
        (Err(error), Some(expected_line)) => panic!(
            "case {name}: {where_} refused an acceptable line (len {}); error {error}; input hex {}",
            expected_line.len(),
            hex(&input)
        ),
        (Err(error), None) => {
            let message = error.to_string();
            let printable: String = input
                .iter()
                .filter(|byte| byte.is_ascii_graphic() || **byte == b' ')
                .map(|byte| *byte as char)
                .collect();
            if printable.len() >= 4 {
                assert!(
                    !message.contains(&printable),
                    "case {name}: {where_} error leaks input; input hex {}",
                    hex(&input)
                );
            }
            assert!(
                !message.is_empty(),
                "case {name}: {where_} empty refusal message; input hex {}",
                hex(&input)
            );
        }
    }
}

/// Reader yielding fixed-size chunks: deterministic fragmentation.
struct ChunkReader {
    data: Vec<u8>,
    pos: usize,
    chunk: usize,
}

impl Read for ChunkReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.pos >= self.data.len() || buf.is_empty() {
            return Ok(0);
        }
        let amount = self.chunk.min(buf.len()).min(self.data.len() - self.pos);
        buf[..amount].copy_from_slice(&self.data[self.pos..self.pos + amount]);
        self.pos += amount;
        Ok(amount)
    }
}

impl BufRead for ChunkReader {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        let end = (self.pos + self.chunk).min(self.data.len());
        Ok(&self.data[self.pos..end])
    }
    fn consume(&mut self, amount: usize) {
        self.pos = (self.pos + amount).min(self.data.len());
    }
}

/// Plain `Read` source: yields at most 2 bytes per call and fails after
/// `fail_on` successful reads. Wrapped in `BufReader::with_capacity(2, ..)`
/// so the failure lands mid-line, after bytes were already consumed.
#[derive(Clone)]
struct FailAfter {
    data: Cursor<Vec<u8>>,
    fail_on: usize,
    ok_reads: Arc<AtomicUsize>,
    bytes_read: Arc<AtomicUsize>,
}

impl Read for FailAfter {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.ok_reads.load(Ordering::SeqCst) >= self.fail_on {
            return Err(std::io::Error::other("injected failure"));
        }
        self.ok_reads.fetch_add(1, Ordering::SeqCst);
        let limit = buf.len().min(2);
        let amount = self.data.read(&mut buf[..limit])?;
        self.bytes_read.fetch_add(amount, Ordering::SeqCst);
        Ok(amount)
    }
}

/// Counts underlying read requests, requested capacity, and actual bytes.
#[derive(Clone)]
struct CountingReader {
    data: Cursor<Vec<u8>>,
    requests: Arc<AtomicUsize>,
    requested: Arc<AtomicUsize>,
    received: Arc<AtomicUsize>,
}

impl Read for CountingReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.requests.fetch_add(1, Ordering::SeqCst);
        self.requested.fetch_add(buf.len(), Ordering::SeqCst);
        let amount = self.data.read(buf)?;
        self.received.fetch_add(amount, Ordering::SeqCst);
        Ok(amount)
    }
}

fn valid_password(seed: &[u8]) -> Vec<u8> {
    let mut input = seed.to_vec();
    input.push(b'\n');
    input
}

#[test]
fn control_accepted_seed_roundtrip() {
    // No encoder exists in this crate; the accepted-seed control is the
    // documented line format itself, checked through the real entry point.
    // The same payloads are reused by `accepted_seed_mutations`.
    for (seed_index, seed) in ACCEPTED_SEEDS.iter().enumerate() {
        let name = format!("control-seed-{seed_index}-{}", hex(seed));
        let input = valid_password(seed);
        assert_case(&name, input);
    }
}

#[test]
fn deterministic_fragmentation() {
    let seeds: [&[u8]; 3] = [
        &b"fragmented secret"[..],
        &b"crlf secret"[..],
        &b"eof-no-newline"[..],
    ];
    for seed in seeds {
        for chunk in 1usize..=64 {
            let mut input = seed.to_vec();
            input.push(b'\r');
            input.push(b'\n');
            let name = format!("frag-chunk-{chunk}-{}", hex(seed));
            let worker_input = input.clone();
            let got = with_watchdog(&name, &input, move || {
                read_password(ChunkReader {
                    data: worker_input,
                    pos: 0,
                    chunk,
                })
            });
            let expected = oracle(&input).unwrap_or_else(|| {
                panic!(
                    "case {name}: mutation {} oracle refused; input hex {}",
                    mutation_label(None),
                    hex(&input)
                )
            });
            let value = got.unwrap_or_else(|error| {
                panic!(
                    "case {name}: mutation {} refused: {error}; input hex {}",
                    mutation_label(None),
                    hex(&input)
                )
            });
            assert_eq!(
                &*value,
                &expected[..],
                "case {name}: offset=n/a byte=n/a value mismatch; input hex {}",
                hex(&input)
            );
        }
    }
}

#[test]
fn mid_read_io_failure() {
    let input = b"before failure\nafter\n".to_vec();
    for fail_on in 0usize..=6 {
        let name = format!("io-fail-after-{fail_on}");
        let worker_input = input.clone();
        let ok_reads = Arc::new(AtomicUsize::new(0));
        let bytes_read = Arc::new(AtomicUsize::new(0));
        let worker_ok_reads = ok_reads.clone();
        let worker_bytes_read = bytes_read.clone();
        let got = with_watchdog(&name, &input, move || {
            read_password(BufReader::with_capacity(
                2,
                FailAfter {
                    data: Cursor::new(worker_input),
                    fail_on,
                    ok_reads: worker_ok_reads,
                    bytes_read: worker_bytes_read,
                },
            ))
        });
        let consumed = bytes_read.load(Ordering::SeqCst);
        match got {
            Ok(value) => panic!(
                "case {name}: offset=n/a byte=n/a unexpected accept on mid-read failure; value len {}; input hex {}",
                value.len(),
                hex(&input)
            ),
            Err(error) => {
                assert!(
                    error.to_string().contains("cannot read"),
                    "case {name}: offset=n/a byte=n/a wrong refusal text: {error}; input hex {}",
                    hex(&input)
                );
                if fail_on > 0 {
                    assert!(
                        consumed > 0,
                        "case {name}: offset=n/a byte=n/a expected failure after bytes consumed, got 0; \
                         ok_reads={}; consumed_bytes={consumed}; input hex {}",
                        ok_reads.load(Ordering::SeqCst),
                        hex(&input)
                    );
                }
            }
        }
    }
}

#[test]
fn size_limit_boundaries() {
    for size in [1usize, 2, 4094, 4095, 4096, 4097, 5000, 8192] {
        for (suffix_name, suffix) in [("\n", &b"\n"[..]), ("\r\n", &b"\r\n"[..]), ("", &b""[..])] {
            let mut input = vec![b'x'; size];
            input.extend_from_slice(suffix);
            let name = format!("limit-{size}-term-{suffix_name}");
            assert_case(&name, input);
        }
    }
}

/// Refusal bound: the reader is wrapped in `BufReader::with_capacity(1024, ..)`,
/// and the production staging cap is `MAX_PASSWORD_BYTES + 2`
/// (bootstrap_stdin.rs:14) with the growth guard at bootstrap_stdin.rs:26.
/// So the source can be asked for, and can deliver, at most
/// `MAX_PASSWORD_BYTES + 2 + 1024` bytes in total, far below 1 MiB.
#[test]
fn one_mib_no_newline_refused() {
    const CAPACITY: usize = 1024;
    let input = vec![b'a'; 1 << 20];
    let name = "one-mib-no-newline";
    let requests = Arc::new(AtomicUsize::new(0));
    let requested = Arc::new(AtomicUsize::new(0));
    let received = Arc::new(AtomicUsize::new(0));
    let worker_input = input.clone();
    let worker = CountingReader {
        data: Cursor::new(worker_input),
        requests: requests.clone(),
        requested: requested.clone(),
        received: received.clone(),
    };
    let got = with_watchdog(name, &input, move || {
        read_password(BufReader::with_capacity(CAPACITY, worker))
    });
    let error = match got {
        Err(error) => error,
        Ok(value) => panic!(
            "case {name}: offset=n/a byte=n/a unexpectedly accepted; value len {}; input hex {}",
            value.len(),
            hex(&input)
        ),
    };
    assert!(
        error.to_string().contains("exceeds"),
        "case {name}: offset=n/a byte=n/a wrong refusal text: {error}; input hex {}",
        hex(&input)
    );
    assert!(
        error.to_string().is_ascii(),
        "case {name}: offset=n/a byte=n/a refusal text leaks non-ascii input; input hex {}",
        hex(&input)
    );
    let bound = MAX_PASSWORD_BYTES + 2 + CAPACITY;
    let requested_total = requested.load(Ordering::SeqCst);
    let received_total = received.load(Ordering::SeqCst);
    assert!(
        requested_total <= bound,
        "case {name}: offset=n/a byte=n/a requested byte capacity {requested_total} exceeds staging bound {bound}; input hex {}",
        hex(&input)
    );
    assert!(
        received_total <= MAX_PASSWORD_BYTES + 2 + CAPACITY,
        "case {name}: offset=n/a byte=n/a received {received_total} bytes exceeds staging bound {}; input hex {}",
        MAX_PASSWORD_BYTES + 2 + CAPACITY,
        hex(&input)
    );
    assert!(
        requested_total < (1 << 20) / 2,
        "case {name}: offset=n/a byte=n/a requested {requested_total} bytes, far less than 1 MiB expected; input hex {}",
        hex(&input)
    );
}

/// RED ORACLE (suspected production defect, kept red on purpose)
///
/// After an oversized-line refusal the reader position has advanced past the
/// refused prefix; the next `read_password` on the same reader therefore
/// returns the leftover tail (`xx`), not the following logical line (`next`).
/// This is tied to production `bootstrap_stdin.rs:32`, where `consume` is
/// applied before the oversize refusal, so the position advances even when
/// the line is refused. Current production behavior returns the tail, so the
/// second assertion below intentionally fails until the defect is fixed.
#[test]
fn oversized_refusal_then_next_line_is_tail() {
    let mut input = vec![b'x'; MAX_PASSWORD_BYTES + 4];
    input.push(b'\n');
    input.extend_from_slice(b"next\n");
    let name = "oversized-refusal-tail";
    let worker_input = input.clone();
    let outcome = with_watchdog(name, &input, move || {
        let mut reader = BufReader::with_capacity(2, Cursor::new(worker_input));
        let first = read_password(&mut reader);
        let second = read_password(&mut reader);
        (first, second)
    });
    let (first, second) = outcome;
    let first_error = first.err().unwrap_or_else(|| {
        panic!(
            "case {name}: oversized line must be refused; \
             first read unexpectedly accepted; offset=n/a byte=n/a; input hex {}",
            hex(&input)
        )
    });
    assert!(
        first_error.to_string().contains("exceeds"),
        "case {name}: offset=n/a byte=n/a wrong refusal text: {first_error}; input hex {}",
        hex(&input)
    );
    let second_value = second.unwrap_or_else(|error| {
        panic!(
            "case {name}: offset=n/a byte=n/a second read refused: {error}; input hex {}",
            hex(&input)
        )
    });
    // RED under current production behavior: the tail is `xx`, not `next`.
    assert_eq!(
        &*second_value,
        b"next",
        "case {name}: offset=n/a byte=n/a second read returned leftover tail \
         instead of next logical line; input hex {}",
        hex(&input)
    );
}

/// Refusals must not echo the supplied bytes, in `Display` or in `Debug`.
#[test]
fn refusal_error_redacts_marker() {
    const MARKER: &[u8] = b"MARKERxyz";
    let mut input = MARKER.to_vec();
    input.extend(std::iter::repeat_n(b'a', MAX_PASSWORD_BYTES + 1));
    input.push(b'\n');
    let name = "refusal-redacts-marker";
    let error = with_watchdog(name, &input, {
        let worker_input = input.clone();
        move || read_password(BufReader::new(Cursor::new(worker_input)))
    })
    .expect_err(
        "case refusal-redacts-marker: offset=n/a byte=n/a oversized marker line must be refused; \
         unexpectedly accepted; input hex could not be rendered",
    );
    let rendered = error.to_string();
    let debugged = format!("{error:?}");
    let marker = std::str::from_utf8(MARKER).expect("marker is ascii");
    assert!(
        !rendered.contains(marker),
        "case {name}: offset=n/a byte=n/a Display leaks marker; input hex {}",
        hex(&input)
    );
    assert!(
        !debugged.contains(marker),
        "case {name}: offset=n/a byte=n/a Debug leaks marker; input hex {}",
        hex(&input)
    );
}

#[test]
fn utf8_nul_and_line_endings() {
    let cases: [&[u8]; 8] = [
        b"multibyte \xc3\xa9\xf0\x9f\x94\x90 ok\n",
        b"\xff\n",
        b"truncated \xc3\n",
        b"surrogate \xed\xa0\x80\n",
        b"overlong \xf4\x90\x80\x80\n",
        b"a\x00b\n",
        b"bare-cr-at-eof\r",
        b"\r\n\n",
    ];
    for case in cases {
        let name = format!("utf8-{}", hex(case));
        assert_case(&name, case.to_vec());
    }
}

#[test]
fn every_proper_prefix() {
    let input = valid_password(b"prefix sweep value");
    for (length, _) in input.iter().enumerate() {
        let prefix = input[..length].to_vec();
        let name = format!("prefix-{length}");
        assert_case(&name, prefix);
    }
}

/// Replacement oracle: if the mutated case is accepted, its decoded value
/// must differ from the unmutated seed's decoded value; refusal is valid.
fn assert_replacement(
    name: &str,
    input: Vec<u8>,
    offset: usize,
    byte: u8,
    seed_decoded: Option<&[u8]>,
) {
    assert_case_meta(name, input.clone(), Some((offset, byte)));
    if let (Some(expected), Some(seed)) = (oracle(&input), seed_decoded) {
        assert_ne!(
            expected,
            seed,
            "case {name}: offset={offset} byte={byte:02x} accepted but decoded value \
             equals the unmutated seed; input hex {}",
            hex(&input)
        );
    }
}

#[test]
fn accepted_seed_mutations() {
    for (seed_index, seed) in ACCEPTED_SEEDS.iter().enumerate() {
        let line = valid_password(seed);
        let seed_decoded = oracle(&line);
        for (length, _) in line.iter().enumerate() {
            let name = format!("mut-seed{seed_index}-prefix-{length}");
            assert_case(&name, line[..length].to_vec());
        }
        for (offset, original) in line.iter().enumerate() {
            for byte in REPLACEMENT_BYTES {
                if *original == byte {
                    continue;
                }
                let mut input = line.clone();
                input[offset] = byte;
                let name = format!("mut-seed{seed_index}-off-{offset}-byte-{byte:02x}");
                assert_replacement(&name, input, offset, byte, seed_decoded.as_deref());
            }
        }
    }
    // Large seed built from the same accepted payload; stride 512 sweep.
    let mut big: Vec<u8> = ACCEPTED_SEEDS[0]
        .iter()
        .cycle()
        .take(MAX_PASSWORD_BYTES)
        .copied()
        .collect();
    big.push(b'\n');
    let big_decoded = oracle(&big);
    for (offset, original) in big.iter().enumerate().step_by(512) {
        for byte in REPLACEMENT_BYTES {
            if *original == byte {
                continue;
            }
            let mut input = big.clone();
            input[offset] = byte;
            let name = format!("mut-big-off-{offset}-byte-{byte:02x}");
            assert_replacement(&name, input, offset, byte, big_decoded.as_deref());
        }
    }
}

#[test]
fn prng_mutations() {
    let base = valid_password(b"prng mutation corpus base");
    let mut rng = Xorshift(0x9E37_79B9_7F4A_7C15);
    for case_index in 0..128 {
        let mut input = base.clone();
        let offset = (rng.next() % input.len() as u64) as usize;
        let byte = (rng.next() % 256) as u8;
        if input[offset] == byte {
            continue;
        }
        input[offset] = byte;
        let name = format!("prng-{case_index}-off-{offset}-byte-{byte:02x}");
        assert_case_meta(&name, input, Some((offset, byte)));
    }
    // Raw pseudo-random byte strings of varying lengths, each checked
    // against the independent oracle under the watchdog.
    let seed_line = valid_password(b"prng mutation corpus base");
    let mut made = 0usize;
    let mut case_index = 0usize;
    while made < 128 {
        case_index += 1;
        let length = 1 + (rng.next() % (MAX_PASSWORD_BYTES as u64 + 8)) as usize;
        let input: Vec<u8> = (0..length).map(|_| (rng.next() % 256) as u8).collect();
        if input.as_slice() == &seed_line[..] {
            continue;
        }
        let name = format!("prng-raw-{case_index}-len-{length}");
        assert_case(&name, input);
        made += 1;
    }
}

/// Valid UTF-8 byte boundaries around MAX_PASSWORD_BYTES.
#[test]
fn utf8_size_cap_boundaries() {
    let cap = MAX_PASSWORD_BYTES;
    // Exactly cap bytes with a two-byte character at the end: accepted.
    let mut fits = vec![b'a'; cap - 2];
    fits.extend_from_slice("\u{00e9}".as_bytes());
    assert_eq!(fits.len(), cap, "case utf8-cap-exact: bad fixture length");
    fits.push(b'\n');
    assert_case("utf8-cap-exact-multibyte-end", fits);
    // cap-1 ASCII bytes + a two-byte code point + LF: line is cap+1 bytes,
    // must be refused by size despite being valid UTF-8.
    let mut cross = vec![b'a'; cap - 1];
    cross.extend_from_slice("\u{00e9}".as_bytes());
    assert_eq!(
        cross.len(),
        cap + 1,
        "case utf8-cap-cross: bad fixture length"
    );
    cross.push(b'\n');
    assert_case("utf8-cap-crossing-multibyte", cross);
}

struct Xorshift(u64);

impl Xorshift {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
}
