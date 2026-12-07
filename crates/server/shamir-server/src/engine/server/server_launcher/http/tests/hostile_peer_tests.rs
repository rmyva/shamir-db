//! Hostile-input tests for `resolve_peer` (proxy.rs:41).
//!
//! Every synchronous case runs on a large-stack worker thread under a
//! 2-second channel watchdog. NOTE: the watchdog only detects
//! non-completion; a CPU loop that never awaits cannot be preempted by
//! it — an actually-hanging case would keep its worker thread alive,
//! which is why a timed-out worker is never joined (joining would hang
//! the test forever and defeat the timeout).
//!
//! Facts preserved from production: `PeerInfo.forwarded_for` is a real
//! `Vec<Vec<u8>>` (no declared count/length field), the 8 KiB cap is
//! `MAX_FORWARD_HEADER_BYTES` (proxy.rs:10), and the `checked_add`
//! (proxy.rs:49) can never overflow before that cap fires, so no test
//! pretends to reach integer overflow.
//!
//! Seeds are built from `std::net` canonical formatting of parsed
//! addresses (see `seed_from_ips`); there is no producer/encoder for
//! `PeerInfo` inside shamir-server (the raw-header producer lives in
//! the `shamir-transport-http` crate's private `service::peer`).
//!
//! Allocator measurement: this library test binary has no other
//! `#[global_allocator]` (`src/main.rs` and the benches are separate
//! binary targets), so a counting allocator below is safe here. It
//! counts REQUESTED BYTES only on the thread that armed its
//! thread-local flag, so parallel tests cannot disturb a measurement.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::net::{IpAddr, SocketAddr};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use shamir_transport_http::PeerInfo;

use super::super::super::proxy::{parse_cidr, resolve_peer, Cidr};

const TRUSTED_8: &[&str] = &["10.0.0.0/8"];
const TRUSTED_MULTI: &[&str] = &["10.0.0.0/8", "172.16.0.0/12"];
const TRUSTED_V6: &[&str] = &["2001:db8::/32"];
const UNTRUSTED_PEER: &str = "192.0.2.1:55";
const WATCHDOG: Duration = Duration::from_secs(2);
const MAX_FORWARD_HEADER_BYTES: usize = 8 * 1024;

thread_local! {
    /// Set around exactly one measured synchronous call on this thread.
    static ARMED: Cell<bool> = const { Cell::new(false) };
    /// Requested bytes observed while armed, on this thread only.
    static MEASURED: Cell<u64> = const { Cell::new(0) };
}

struct CountingAlloc;

// SAFETY: every allocator method is a plain forwarding call to the
// corresponding `System` (std) method with identical arguments, so all
// allocation/deallocation safety and global-allocator uniqueness rules
// are upheld by `System` itself; the extra bookkeeping only touches
// non-allocating thread-local `Cell`s and never dereferences pointers.
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ARMED.with(|armed| {
            if armed.get() {
                MEASURED.with(|measured| measured.set(measured.get() + layout.size() as u64));
            }
        });
        // SAFETY: plain forwarding to the system allocator.
        System.alloc(layout)
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        ARMED.with(|armed| {
            if armed.get() {
                MEASURED.with(|measured| measured.set(measured.get() + layout.size() as u64));
            }
        });
        // SAFETY: plain forwarding to the system allocator.
        System.alloc_zeroed(layout)
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        // SAFETY: plain forwarding to the system allocator.
        System.dealloc(pointer, layout)
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        ARMED.with(|armed| {
            if armed.get() {
                MEASURED.with(|measured| measured.set(measured.get() + new_size as u64));
            }
        });
        // SAFETY: plain forwarding to the system allocator.
        System.realloc(pointer, layout, new_size)
    }
}

#[global_allocator]
static COUNTING_ALLOC: CountingAlloc = CountingAlloc;

fn arm_measurement() {
    ARMED.with(|armed| armed.set(true));
    MEASURED.with(|measured| measured.set(0));
}

fn disarm_measurement() -> u64 {
    ARMED.with(|armed| armed.set(false));
    MEASURED.with(Cell::get)
}

#[derive(Clone, Copy)]
enum Want {
    /// Parsed chain resolves to this socket address.
    Exact(&'static str),
    /// Falls back to the canonical TCP peer address.
    Tcp,
    /// Either the TCP fallback or a canonical-stable accepted address.
    Stable,
}

struct Case {
    name: String,
    peer: &'static str,
    headers: Vec<Vec<u8>>,
    trusted: &'static [&'static str],
    want: Want,
    /// Mutation diagnostics: truncation offset (proper prefix) and/or
    /// replacement byte; n/a for unmutated controls and PRNG data.
    mutation: Option<(Option<usize>, Option<u8>)>,
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn byte(&mut self) -> u8 {
        (self.next() >> 33) as u8
    }
}

fn hex_bounded(bytes: &[u8]) -> String {
    let shown = &bytes[..bytes.len().min(128)];
    let mut text = shown.iter().map(|b| format!("{b:02x}")).collect::<String>();
    if bytes.len() > 128 {
        text.push_str("...(truncated)");
    }
    text
}

fn headers(parts: &[&[u8]]) -> Vec<Vec<u8>> {
    parts.iter().map(|part| part.to_vec()).collect()
}

/// Deterministic fixture builder: joins the canonical `std::net`
/// display of each parsed address with commas (no hand-typed bytes).
fn seed_from_ips(parts: &[&str]) -> Vec<u8> {
    parts
        .iter()
        .map(|value| {
            value
                .parse::<IpAddr>()
                .expect("valid fixture address")
                .to_string()
        })
        .collect::<Vec<String>>()
        .join(",")
        .into_bytes()
}

/// Same fixture builder for socket-form seeds: canonical
/// `SocketAddr::to_string` of each parsed socket, comma-joined.
fn seed_from_sockets(parts: &[&str]) -> Vec<u8> {
    parts
        .iter()
        .map(|value| {
            value
                .parse::<SocketAddr>()
                .expect("valid fixture socket")
                .to_string()
        })
        .collect::<Vec<String>>()
        .join(",")
        .into_bytes()
}

/// Wraps a canonical seed in trusted-proxy whitespace noise; the
/// trimmed parts stay the canonical addresses of the seed.
fn whitespace_wrapped(seed: &[u8]) -> Vec<u8> {
    let seed = String::from_utf8(seed.to_vec()).expect("seed is canonical text");
    format!("  {seed} ").into_bytes()
}

/// Builds a long trusted chain ending at one untrusted address, from
/// parsed addresses and their canonical display only.
fn repeated_chain(trusted: &str, times: usize, edge: &str) -> Vec<u8> {
    let trusted = trusted
        .parse::<IpAddr>()
        .expect("valid fixture address")
        .to_string();
    let edge = edge
        .parse::<IpAddr>()
        .expect("valid fixture address")
        .to_string();
    let unit = format!("{trusted},");
    let mut value = unit.repeat(times);
    value.push_str(&edge);
    value.into_bytes()
}

fn padded_ip(total: usize) -> Vec<u8> {
    let mut value = seed_from_ips(&["203.0.113.7"]);
    assert!(value.len() <= total, "pad target below seed length");
    value.resize(total, b' ');
    value
}

fn over_cap_seed() -> Vec<u8> {
    let mut value = seed_from_ips(&["203.0.113.7"]);
    value.extend_from_slice(b",");
    let unit = value.clone();
    while value.len() < MAX_FORWARD_HEADER_BYTES + 1 {
        value.extend_from_slice(&unit);
    }
    value.truncate(MAX_FORWARD_HEADER_BYTES + 1);
    assert_eq!(value.len(), MAX_FORWARD_HEADER_BYTES + 1);
    value
}

fn case(name: &str, peer: &'static str, headers: Vec<Vec<u8>>, want: Want) -> Case {
    Case {
        name: name.to_string(),
        peer,
        headers,
        trusted: TRUSTED_8,
        want,
        mutation: None,
    }
}

impl Case {
    fn with_trusted(mut self, trusted: &'static [&'static str]) -> Case {
        self.trusted = trusted;
        self
    }

    fn mutated_at(mut self, offset: usize, byte: u8) -> Case {
        self.mutation = Some((Some(offset), Some(byte)));
        self
    }

    fn truncated_at(mut self, offset: usize) -> Case {
        self.mutation = Some((Some(offset), None));
        self
    }
}

/// Runs one case on a 32 MiB worker thread with a 2-second watchdog.
/// Asserts: the outcome (exact peer, TCP fallback, or canonical-stable
/// acceptance), determinism (two resolves agree), and that the SAME
/// headers delivered by a peer outside every configured trusted range
/// still resolve to that canonical TCP peer. Timeout/disconnect never
/// joins the worker (a CPU-bound worker cannot be preempted; joining
/// would hang forever).
fn run_case(test_case: Case) {
    let trusted = test_case
        .trusted
        .iter()
        .map(|value| parse_cidr(value).expect("valid trusted CIDR fixture"))
        .collect::<Vec<Cidr>>();
    let peer = PeerInfo {
        addr: test_case.peer.parse().expect("valid peer fixture"),
        tls: false,
        forwarded_for: test_case.headers.clone(),
    };
    let expected = match test_case.want {
        Want::Exact(text) => text.parse().expect("valid expected fixture"),
        Want::Tcp | Want::Stable => peer.addr,
    };
    let outsider_addr: SocketAddr = UNTRUSTED_PEER.parse().expect("valid outsider fixture");
    let input_hex = hex_bounded(&test_case.headers.concat());
    let name = test_case.name;
    let (offset_text, byte_text) = match test_case.mutation {
        Some((offset, byte)) => (
            offset.map_or_else(|| "n/a".to_string(), |value| value.to_string()),
            byte.map_or_else(|| "n/a".to_string(), |value| format!("0x{value:02x}")),
        ),
        None => ("n/a".to_string(), "n/a".to_string()),
    };
    let (sender, receiver) =
        mpsc::channel::<(SocketAddr, SocketAddr, SocketAddr, Option<SocketAddr>)>();
    let worker_headers = test_case.headers.clone();
    let worker = thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .name("resolve-peer-case".to_string())
        .spawn(move || {
            let first = resolve_peer(&peer, &trusted);
            let second = resolve_peer(&peer, &trusted);
            let outsider = PeerInfo {
                addr: outsider_addr,
                tls: false,
                forwarded_for: worker_headers,
            };
            let from_outsider = resolve_peer(&outsider, &trusted);
            // Production normalization round-trip: every non-fallback
            // result must re-resolve to itself from a forwarded header
            // holding only its canonical IP text (same trusted CIDRs,
            // same trusted peer, same socket port).
            let normalized = if first != peer.addr {
                let header = first.ip().to_string().into_bytes();
                let replay = PeerInfo {
                    addr: peer.addr,
                    tls: false,
                    forwarded_for: vec![header],
                };
                Some(resolve_peer(&replay, &trusted))
            } else {
                None
            };
            let _ = sender.send((first, second, from_outsider, normalized));
        })
        .expect("spawn case worker");
    let (first, second, from_outsider, normalized) = match receiver.recv_timeout(WATCHDOG) {
        Ok(tuple) => tuple,
        Err(error) => {
            panic!("case {name} (offset {offset_text}, byte {byte_text}) did not answer within 2s ({error}); input hex: {input_hex}");
        }
    };
    assert!(
        first == second,
        "case {name} (offset {offset_text}, byte {byte_text}): not deterministic; input hex: {input_hex}"
    );
    if let Want::Exact(_) | Want::Tcp = test_case.want {
        assert!(
            first == expected,
            "case {name} (offset {offset_text}, byte {byte_text}): got {first}, want {expected}; input hex: {input_hex}"
        );
    }
    if let Some(replayed) = normalized {
        assert!(
            replayed == first,
            "case {name} (offset {offset_text}, byte {byte_text}): normalization round-trip resolved {replayed}, want {first}; input hex: {input_hex}"
        );
    }
    assert!(
        from_outsider == outsider_addr,
        "case {name} (offset {offset_text}, byte {byte_text}): same headers from untrusted peer {UNTRUSTED_PEER} resolved to {from_outsider} instead of {outsider_addr}; input hex: {input_hex}"
    );
    worker.join().expect("case worker panicked");
}

fn accepted_controls() -> Vec<Case> {
    vec![
        case(
            "ctl-single-v4",
            "10.0.0.9:443",
            headers(&[&seed_from_ips(&["203.0.113.7"])]),
            Want::Exact("203.0.113.7:443"),
        ),
        case(
            "ctl-comma-chain",
            "10.0.0.9:443",
            headers(&[&seed_from_ips(&["10.0.0.5", "203.0.113.7"])]),
            Want::Exact("203.0.113.7:443"),
        ),
        case(
            "ctl-right-to-left",
            "10.0.0.9:443",
            headers(&[
                &seed_from_ips(&["10.0.0.5"]),
                &seed_from_ips(&["203.0.113.7"]),
            ]),
            Want::Exact("203.0.113.7:443"),
        ),
        case(
            "ctl-socket-port-ignored",
            "10.0.0.9:443",
            headers(&[&seed_from_sockets(&["203.0.113.7:8443"])]),
            Want::Exact("203.0.113.7:443"),
        ),
        case(
            "ctl-mapped-v6",
            "10.0.0.9:443",
            headers(&[&seed_from_ips(&["::ffff:203.0.113.7"])]),
            Want::Exact("203.0.113.7:443"),
        ),
        case(
            "ctl-v6",
            "[2001:db8::9]:443",
            headers(&[&seed_from_ips(&["2001:db8::5"])]),
            Want::Exact("[2001:db8::5]:443"),
        )
        .with_trusted(TRUSTED_V6),
        case(
            "ctl-trimmed",
            "10.0.0.9:443",
            headers(&[&whitespace_wrapped(&seed_from_ips(&[
                "203.0.113.7",
                "10.0.0.5",
            ]))]),
            Want::Exact("203.0.113.7:443"),
        ),
        case(
            "ctl-duplicate-header",
            "10.0.0.9:443",
            headers(&[seed_from_ips(&["203.0.113.7", "10.0.0.5"]).as_slice(); 2]),
            Want::Exact("203.0.113.7:443"),
        ),
        case(
            "ctl-long-chain",
            "10.0.0.9:443",
            headers(&[&repeated_chain("10.0.0.5", 299, "203.0.113.7")]),
            Want::Exact("203.0.113.7:443"),
        ),
        case(
            "ctl-all-trusted",
            "10.0.0.9:443",
            headers(&[&seed_from_ips(&["10.0.0.5", "172.16.9.9"])]),
            Want::Tcp,
        )
        .with_trusted(TRUSTED_MULTI),
        case(
            "ctl-v6-socket",
            "[2001:db8::9]:443",
            headers(&[&seed_from_sockets(&["[2001:db8::5]:443"])]),
            Want::Exact("[2001:db8::5]:443"),
        )
        .with_trusted(TRUSTED_V6),
        case(
            "ctl-socket-chain-port-ignored",
            "10.0.0.9:443",
            headers(&[&seed_from_sockets(&[
                "[2001:db8::5]:8443",
                "203.0.113.7:9999",
            ])]),
            Want::Exact("203.0.113.7:443"),
        ),
        case("ctl-no-headers", "10.0.0.9:443", headers(&[]), Want::Tcp),
    ]
}

fn malformed_cases() -> Vec<Case> {
    let raw: &[(&str, &[u8])] = &[
        ("empty-header", b""),
        ("space-only", b" "),
        ("two-spaces", b"  "),
        ("tab-only", b"\t"),
        ("comma-only", b","),
        ("comma-comma", b",,"),
        ("space-comma-space", b" , "),
        ("leading-comma", b",203.0.113.7"),
        ("trailing-comma", b"203.0.113.7,"),
        ("quoted-ip", b"\"203.0.113.7\""),
        ("obs-fold-junk", b"203.0.113.7,\r\n\t junk"),
        ("crlf-only", b"\r\n"),
        ("four-octets-deep", b"1.2.3.4.5"),
        ("octet-256", b"203.0.113.256"),
        ("bracketed-no-port", b"[203.0.113.7]"),
        ("v6-zone-eth0", b"fe80::1%eth0"),
        ("v6-zone-index", b"fe80::1%1"),
        ("non-utf8-bom", &[0xff, 0xfe]),
        ("non-utf8-suffix", &[b'2', b'0', b'3', b'.', 0xff]),
        ("nul-suffix", b"203.0.113.7\0"),
        ("nul-only", b"\0"),
        ("junk-mid-chain", b"203.0.113.7 , junk"),
        ("unbracketed-v4-mapped-port", b"::ffff:203.0.113.7:8443"),
        ("octet-999s", b"999.999.999.999"),
        ("rfc7239-for-token", b"for=203.0.113.7"),
        ("rfc7239-for-by", b"for=203.0.113.7;by=10.0.0.5"),
    ];
    raw.iter()
        .map(|(name, bytes)| case(name, "10.0.0.9:443", headers(&[*bytes]), Want::Tcp))
        .collect()
}

fn trust_cases() -> Vec<Case> {
    vec![
        case(
            "trust-untrusted-peer",
            UNTRUSTED_PEER,
            headers(&[&seed_from_ips(&["203.0.113.7"])]),
            Want::Tcp,
        ),
        case(
            "trust-untrusted-hostile",
            UNTRUSTED_PEER,
            headers(&[b"\xff,junk"]),
            Want::Tcp,
        ),
        case(
            "trust-all-trusted-chain",
            "10.0.0.9:443",
            headers(&[&seed_from_ips(&["10.0.0.5"])]),
            Want::Tcp,
        ),
        case(
            "trust-two-headers-rightmost",
            "10.0.0.9:443",
            headers(&[
                &seed_from_ips(&["10.0.0.5"]),
                &seed_from_ips(&["203.0.113.7"]),
            ]),
            Want::Exact("203.0.113.7:443"),
        ),
        case(
            "trust-mid-chain-untrusted",
            "10.0.0.9:443",
            headers(&[&seed_from_ips(&["172.16.0.9", "10.0.0.5", "203.0.113.7"])]),
            Want::Exact("203.0.113.7:443"),
        )
        .with_trusted(TRUSTED_MULTI),
        case(
            "trust-rightmost-wins",
            "10.0.0.9:443",
            headers(&[&seed_from_ips(&["10.0.0.5", "203.0.113.9"])]),
            Want::Exact("203.0.113.9:443"),
        ),
        case(
            "trust-mapped-trusted-peer",
            "[::ffff:10.0.0.9]:443",
            headers(&[&seed_from_ips(&["203.0.113.7"])]),
            Want::Exact("203.0.113.7:443"),
        ),
        case(
            "trust-empty-chain-after-parses",
            "10.0.0.9:443",
            headers(&[&seed_from_ips(&["10.0.0.5"]), &seed_from_ips(&["10.0.0.6"])]),
            Want::Tcp,
        ),
    ]
}

fn boundary_cases() -> Vec<Case> {
    let tail = seed_from_ips(&["9.9.9.9"]);
    assert_eq!(tail.len(), 7);
    vec![
        case(
            "bound-total-8191",
            "10.0.0.9:443",
            headers(&[&padded_ip(8191)]),
            Want::Exact("203.0.113.7:443"),
        ),
        case(
            "bound-total-8192",
            "10.0.0.9:443",
            headers(&[&padded_ip(8192)]),
            Want::Exact("203.0.113.7:443"),
        ),
        case(
            "bound-total-8193",
            "10.0.0.9:443",
            headers(&[&padded_ip(8193)]),
            Want::Tcp,
        ),
        case(
            "bound-split-total-8192",
            "10.0.0.9:443",
            headers(&[&padded_ip(8192 - tail.len()), &tail]),
            Want::Exact("9.9.9.9:443"),
        ),
        case(
            "bound-split-total-8193",
            "10.0.0.9:443",
            headers(&[&padded_ip(8193 - tail.len()), &tail]),
            Want::Tcp,
        ),
        case(
            "bound-split-over-8193",
            "10.0.0.9:443",
            headers(&[&padded_ip(8192), &tail]),
            Want::Tcp,
        ),
    ]
}

fn prefix_cases() -> Vec<Case> {
    let seeds: [(&str, Vec<u8>); 3] = [
        ("v4", seed_from_ips(&["198.51.100.9", "10.0.0.55"])),
        ("pair", seed_from_ips(&["10.0.0.5", "203.0.113.9"])),
        ("v6", seed_from_ips(&["2001:db8::5"])),
    ];
    let mut cases = Vec::new();
    for (label, seed) in seeds {
        cases.push(
            case(
                &format!("prefix-{label}-empty"),
                "10.0.0.9:443",
                headers(&[&[]]),
                Want::Tcp,
            )
            .truncated_at(0),
        );
        for len in 1..seed.len() {
            cases.push(
                case(
                    &format!("prefix-{label}-{len}"),
                    "10.0.0.9:443",
                    headers(&[&seed[..len]]),
                    Want::Stable,
                )
                .truncated_at(len),
            );
        }
    }
    cases
}

fn replacement_cases() -> Vec<Case> {
    let seed = seed_from_ips(&["198.51.100.9", "10.0.0.5"]);
    let mut cases = Vec::new();
    for offset in 0..seed.len() {
        for value in [0x00u8, 0xff, 0x7f, 0x80] {
            assert_ne!(seed[offset], value, "replacement must change the byte");
            let mut mutated = seed.clone();
            mutated[offset] = value;
            cases.push(
                case(
                    &format!("repl@{offset}=0x{value:02x}"),
                    "10.0.0.9:443",
                    headers(&[&mutated]),
                    Want::Stable,
                )
                .mutated_at(offset, value),
            );
        }
    }
    cases
}

fn stride_cases() -> Vec<Case> {
    let seed = over_cap_seed();
    let mut cases = Vec::new();
    for offset in (0..seed.len()).step_by(512) {
        for value in [0x00u8, 0xff, 0x7f, 0x80] {
            assert_ne!(seed[offset], value, "replacement must change the byte");
            let mut mutated = seed.clone();
            mutated[offset] = value;
            cases.push(
                case(
                    &format!("stride@{offset}=0x{value:02x}"),
                    "10.0.0.9:443",
                    headers(&[&mutated]),
                    Want::Tcp,
                )
                .mutated_at(offset, value),
            );
        }
    }
    cases
}

fn prng_cases() -> Vec<Case> {
    let mut rng = Rng(0x1234_5678_9ABC_DEF1);
    let mut cases = Vec::new();
    for index in 0..51 {
        let bytes = (0..24).map(|_| rng.byte()).collect::<Vec<u8>>();
        cases.push(case(
            &format!("prng-{index}"),
            "10.0.0.9:443",
            headers(&[&bytes]),
            Want::Stable,
        ));
    }
    cases
}

fn all_cases() -> Vec<Case> {
    let mut cases = accepted_controls();
    cases.extend(malformed_cases());
    cases.extend(trust_cases());
    cases.extend(boundary_cases());
    cases.extend(prefix_cases());
    cases.extend(replacement_cases());
    cases.extend(stride_cases());
    cases.extend(prng_cases());
    cases
}

#[test]
fn total_case_count_is_309() {
    assert_eq!(all_cases().len(), 309);
}

#[test]
fn accepted_seed_controls() {
    let cases = accepted_controls();
    // 12 genuinely accepted positive controls + ctl-no-headers (Tcp).
    assert_eq!(cases.len(), 13);
    for test_case in cases {
        run_case(test_case);
    }
}

#[test]
fn malformed_inputs_fall_back() {
    let cases = malformed_cases();
    assert_eq!(cases.len(), 26);
    for test_case in cases {
        run_case(test_case);
    }
}

#[test]
fn trust_boundaries_resolve_as_documented() {
    let cases = trust_cases();
    assert_eq!(cases.len(), 8);
    for test_case in cases {
        run_case(test_case);
    }
}

#[test]
fn total_header_bytes_cap_boundaries() {
    let cases = boundary_cases();
    assert_eq!(cases.len(), 6);
    for test_case in cases {
        run_case(test_case);
    }
}

#[test]
fn every_seed_prefix_terminates_and_is_stable() {
    let cases = prefix_cases();
    assert_eq!(cases.len(), 53);
    for test_case in cases {
        run_case(test_case);
    }
}

#[test]
fn every_single_byte_replacement_terminates_and_is_stable() {
    let cases = replacement_cases();
    assert_eq!(cases.len(), 84);
    for test_case in cases {
        run_case(test_case);
    }
}

#[test]
fn over_cap_seed_replacements_fall_back() {
    let cases = stride_cases();
    assert_eq!(cases.len(), 68);
    for test_case in cases {
        run_case(test_case);
    }
}

#[test]
fn pseudo_random_headers_terminate_and_are_stable() {
    let cases = prng_cases();
    assert_eq!(cases.len(), 51);
    for test_case in cases {
        run_case(test_case);
    }
}

/// Measures allocator-requested bytes for the single 8193-byte header.
/// Zero-byte expectation derived from proxy.rs:46-52: `total` is
/// checked against MAX_FORWARD_HEADER_BYTES (proxy.rs:10) by
/// `checked_add` (proxy.rs:49) BEFORE UTF-8 parsing (proxy.rs:53) and
/// any chain push (proxy.rs:65); `Vec::new()` (proxy.rs:47) does not
/// allocate. The 8193-byte header therefore returns the fallback
/// without a single requested byte. Setup runs before arming so test
/// construction bytes are not counted; result formatting happens after
/// disarm.
#[test]
fn over_cap_header_requests_zero_allocator_bytes_before_refusal() {
    let trusted = TRUSTED_8
        .iter()
        .map(|value| parse_cidr(value).expect("valid trusted CIDR fixture"))
        .collect::<Vec<Cidr>>();
    let header = padded_ip(MAX_FORWARD_HEADER_BYTES + 1);
    assert_eq!(header.len(), MAX_FORWARD_HEADER_BYTES + 1);
    let peer = PeerInfo {
        addr: "10.0.0.9:443".parse().expect("valid peer fixture"),
        tls: false,
        forwarded_for: vec![header],
    };
    let (sender, receiver) = mpsc::channel::<(u64, SocketAddr)>();
    let _worker = thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .name("resolve-peer-alloc".to_string())
        .spawn(move || {
            arm_measurement();
            let resolved = resolve_peer(&peer, &trusted);
            let measured = disarm_measurement();
            let _ = sender.send((measured, resolved));
        })
        .expect("spawn allocation worker");
    let (measured, resolved) = match receiver.recv_timeout(WATCHDOG) {
        Ok(pair) => pair,
        Err(error) => {
            panic!("allocation case did not answer within 2s ({error})");
        }
    };
    assert_eq!(
        resolved,
        "10.0.0.9:443".parse::<SocketAddr>().expect("valid fixture"),
        "over-cap refusal must fall back to the canonical TCP peer"
    );
    assert_eq!(
        measured, 0,
        "over-cap refusal requested {measured} allocator bytes; expected 0 (cap enforced before allocation)"
    );
}
