//! Hostile-input tests for the public `tls::load_or_generate` entry point.
//!
//! Seeds come only from the crate's own producer: `load_or_generate` itself on
//! the missing-files path generates the accepted pairs; the same files
//! reloaded are the accepted-seed control. Every mutated case runs on its own
//! named watchdog thread, must end in a typed refusal (the `TlsError` variant
//! is asserted, never a message prefix) or a documented stable `Ok`, and must
//! leave the on-disk pair byte-identical (or the missing state intact) before
//! the same-directory accepted control reload. A CPU-only loop that never
//! awaits cannot be preempted by the watchdog; the watchdog only detects hangs
//! that reach the OS scheduler.
//!
//! Allocation: no `#[global_allocator]` existed in this test binary, so a
//! test-only counting allocator is installed. It counts REQUESTED BYTES (not
//! call sites) only on the thread that armed the thread-local flag, forwards
//! to `System` untouched otherwise, and stays disarmed by default so parallel
//! tests cannot disturb a measured case. The 1 MiB padding case asserts the
//! requested bytes reach at least the padded file size, derived from the
//! whole-file read in `read_pem_file` (tls.rs); the crate's size cap sits at
//! 1 MiB exactly, so this file is read in full.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::fs;
use std::path::Path;
use std::sync::mpsc;
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

use tempfile::tempdir;

use shamir_server_security::tls::{load_or_generate, TlsError};

thread_local! {
    /// Armed total of requested allocation bytes for the current case; `None`
    /// means disarmed (default), so untouched threads forward to `System`.
    static ARMED_REQUESTED: Cell<Option<usize>> = const { Cell::new(None) };
}

/// Test-only allocator: forwards every operation to [`System`] and, while the
/// calling thread is armed, adds the requested byte count (alloc size,
/// alloc_zeroed size, realloc new size).
struct CountingAllocator;

// SAFETY: every method is a pure forwarding call to `System` (which is a
// valid GlobalAlloc) plus a thread-local counter update with no unwinding or
// pointer arithmetic; the returned pointers are exactly `System`'s.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        arm_add(layout.size());
        // SAFETY: forwarded to System with the caller's layout unmodified.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        arm_add(layout.size());
        // SAFETY: forwarded to System with the caller's layout unmodified.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        arm_add(new_size);
        // SAFETY: ptr/layout/new_size come from the caller's prior successful
        // allocation contract and are passed to System unchanged.
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: ptr/layout match the caller's prior successful allocation.
        unsafe { System.dealloc(ptr, layout) }
    }
}

fn arm_add(bytes: usize) {
    ARMED_REQUESTED.with(|cell| {
        if let Some(total) = cell.get().and_then(|t| t.checked_add(bytes)) {
            cell.set(Some(total));
        }
    });
}

/// RAII guard for one measured synchronous case: arms on construction, always
/// disarms on drop (also on panic) so a panicking case cannot leave the
/// thread-local counting flag set for later tests on the same worker thread.
struct ArmedAllocGuard {
    total: usize,
}

impl ArmedAllocGuard {
    fn arm() -> Self {
        ARMED_REQUESTED.with(|cell| cell.set(Some(0)));
        Self { total: 0 }
    }

    /// Disarms (idempotent, panic-safe) and returns the requested-byte total.
    fn disarm_total(mut self) -> usize {
        ARMED_REQUESTED.with(|cell| {
            if let Some(total) = cell.take() {
                self.total = total;
            }
        });
        self.total
    }
}

impl Drop for ArmedAllocGuard {
    fn drop(&mut self) {
        ARMED_REQUESTED.with(|cell| cell.set(None));
    }
}

// SAFETY: global allocator registration only; the implementation above is
// sound and disarmed-by-default, so non-test threads get System behaviour.
#[global_allocator]
static COUNTING_ALLOCATOR: CountingAllocator = CountingAllocator;

/// Deterministic test-only xorshift64 PRNG with a fixed nonzero seed; the
/// corpus is never seeded from the OS.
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

    fn fill(&mut self, out: &mut [u8]) {
        for chunk in out.chunks_mut(8) {
            let v = self.next().to_le_bytes();
            chunk.copy_from_slice(&v[..chunk.len()]);
        }
    }
}

/// First 128 bytes of an input as hex, for failure messages.
fn hex_prefix(input: &[u8]) -> String {
    let mut s = String::new();
    for b in input.iter().take(128) {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

/// Per-case watchdog budget. It exists to catch a hostile input that makes
/// the SUT loop or hang forever; the SUT's work for any accepted-sized input
/// is CPU-only PEM parsing plus a handful of small file reads/writes
/// (read_pem_file / load_or_generate in tls.rs), which completes in
/// milliseconds. A few seconds can still elapse inside one case on a loaded
/// Windows runner (antivirus/indexer scanning a freshly written file, a
/// 32 MiB stack commit or thread-creation stall, a lock held on the rewritten
/// path) — CI observed exactly one such case (prefix-326, >2 s in a ~8 s
/// ~500-case run). The budget therefore tolerates a multi-second I/O stall
/// while still catching an infinite loop far below nextest's 180 s per-test
/// kill.
const CASE_BUDGET: Duration = Duration::from_secs(30);

/// Wall-clock duration of every completed case, in microseconds, for the
/// failure-only slowest-cases report. Test-only shared state in a test
/// binary (no runtime contention); poison recovery is safe because the vec
/// is only ever appended to.
static CASE_TIMES: Mutex<Vec<(String, u128)>> = Mutex::new(Vec::new());

fn record_case_time(name: &str, micros: u128) {
    let mut times = match CASE_TIMES.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    times.push((name.to_string(), micros));
}

/// Failure-only summary of the slowest completed cases (name=ms), so a
/// timeout names the context: one stalled case against the neighbours'
/// milliseconds. Printed only from the timeout panic path.
fn slowest_cases_summary() -> String {
    let times = match CASE_TIMES.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    let mut ranked: Vec<_> = times.iter().map(|(n, us)| (n.as_str(), *us)).collect();
    ranked.sort_unstable_by_key(|entry| std::cmp::Reverse(entry.1));
    ranked
        .into_iter()
        .take(5)
        .map(|(n, us)| format!("{n}={}.{}ms", us / 1000, (us % 1000) / 100))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Runs one named case on a worker thread with a 32 MiB stack under
/// [`CASE_BUDGET`]; a timeout fails with the case name, the elapsed time, the
/// input as hex and the slowest completed cases. A CPU-only loop that never
/// awaits cannot be preempted by this.
fn run_case(name: &str, input: &[u8], case: impl FnOnce() + Send + 'static) {
    let started = Instant::now();
    let (tx, rx) = mpsc::channel::<()>();
    let handle = thread::Builder::new()
        .name(format!("tls-load-case-{name}"))
        .stack_size(32 * 1024 * 1024)
        .spawn(move || {
            case();
            let _ = tx.send(());
        })
        .unwrap_or_else(|e| panic!("case {name}: worker spawn failed: {e}"));
    match rx.recv_timeout(CASE_BUDGET) {
        Ok(()) => {
            record_case_time(name, started.elapsed().as_micros());
            handle.join().expect("worker thread panicked");
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            handle.join().expect("worker panicked before signalling")
        }
        Err(mpsc::RecvTimeoutError::Timeout) => {
            // Report FIRST (failure-only output), then join the worker BEFORE
            // letting the panic unwind: the calling test's TempDir is dropped
            // during unwinding, and deleting the fixture directory under a
            // still-running worker produced a second, misleading panic
            // (`control reload not stable: cert_exists: false`) that hid the
            // real timeout. Joining keeps the directory alive until the
            // worker has left it, so a timeout reports exactly one panic with
            // the real cause. A worker that genuinely loops forever blocks
            // the join until nextest's 180 s kill, with the directory intact.
            eprintln!(
                "case {name} did not terminate within {:?}; elapsed {:?}; \
                 input hex[:128]={}; slowest completed cases: {}",
                CASE_BUDGET,
                started.elapsed(),
                hex_prefix(input),
                slowest_cases_summary(),
            );
            let _ = handle.join();
            panic!(
                "case {name} did not terminate within {:?}; elapsed {:?}; input hex[:128]={}",
                CASE_BUDGET,
                started.elapsed(),
                hex_prefix(input)
            );
        }
    }
}

/// Accepted seed: generate a pair through the crate's own producer on the
/// missing-files path. Returns the generated cert bytes as the control input.
fn seed_pair(dir: &Path) -> Vec<u8> {
    match load_or_generate(&dir.join("cert.pem"), &dir.join("key.pem"), vec![]) {
        Ok(loaded) => assert!(loaded.generated, "expected fresh generation"),
        Err(e) => panic!("seed generation failed: {e:?}"),
    }
    fs::read(dir.join("cert.pem")).expect("read seeded cert")
}

fn read_pair(dir: &Path) -> (Vec<u8>, Vec<u8>) {
    (
        fs::read(dir.join("cert.pem")).expect("read cert snapshot"),
        fs::read(dir.join("key.pem")).expect("read key snapshot"),
    )
}

/// Asserts the on-disk pair is byte-identical to the pre-call snapshots (the
/// SUT must not rewrite or repair files on refusal).
fn assert_pair_untouched(dir: &Path, cert_snap: &[u8], key_snap: &[u8], label: &str) {
    let (cert_now, key_now) = read_pair(dir);
    assert_eq!(
        cert_now, cert_snap,
        "{label}: cert bytes mutated by the SUT"
    );
    assert_eq!(key_now, key_snap, "{label}: key bytes mutated by the SUT");
}

/// Accepted control on the same directory: the original pair reloads with
/// `generated == false` (decode of the persisted encode is stable).
fn expect_control_reload(dir: &Path, cert_bytes: &[u8], label: &str) {
    fs::write(dir.join("cert.pem"), cert_bytes).expect("restore cert");
    match reload_generated_flag(dir) {
        Ok(false) => {}
        other => panic!("{label}: control reload not stable: {other:?}"),
    }
}

fn reload_generated_flag(dir: &Path) -> Result<bool, TlsError> {
    load_or_generate(&dir.join("cert.pem"), &dir.join("key.pem"), vec![]).map(|l| l.generated)
}

/// Strict typed refusal (`TlsError::Build`) plus snapshot check and
/// same-directory accepted control. Only for inputs that cannot parse.
fn expect_build_refusal(
    dir: &Path,
    cert_bytes: &[u8],
    key_snap: &[u8],
    label: &str,
    control: &[u8],
) {
    fs::write(dir.join("cert.pem"), cert_bytes).expect("write hostile cert");
    match load_or_generate(&dir.join("cert.pem"), &dir.join("key.pem"), vec![]) {
        Err(TlsError::Build(_)) => {}
        Err(e) => panic!(
            "{label}: expected TlsError::Build, got {e:?}; input hex[:128]={}",
            hex_prefix(cert_bytes)
        ),
        Ok(_) => panic!(
            "{label}: hostile cert accepted; input hex[:128]={}",
            hex_prefix(cert_bytes)
        ),
    }
    assert_pair_untouched(dir, cert_bytes, key_snap, label);
    expect_control_reload(dir, control, label);
}

/// Typed outcome for a mutation the PEM layer may legitimately still parse:
/// `TlsError::Build` refusal, or a documented `Ok` that must not regenerate
/// and whose persisted encode stays stable under the same-directory control.
fn expect_refusal_or_stable(
    dir: &Path,
    cert_bytes: &[u8],
    key_snap: &[u8],
    label: &str,
    control: &[u8],
) {
    fs::write(dir.join("cert.pem"), cert_bytes).expect("write mutated cert");
    match load_or_generate(&dir.join("cert.pem"), &dir.join("key.pem"), vec![]) {
        Err(TlsError::Build(_)) => {}
        Ok(loaded) => {
            assert!(
                !loaded.generated,
                "{label}: mutated input silently regenerated the pair"
            );
            // Stability law at the public boundary (the loader exposes no PEM
            // re-encoder or config equality): a second load of the same
            // unchanged mutated files must again succeed without regenerating.
            match reload_generated_flag(dir) {
                Ok(false) => {}
                other => panic!("{label}: accepted mutation not stable on reload: {other:?}"),
            }
        }
        Err(e) => panic!(
            "{label}: expected Build refusal or stable Ok, got {e:?}; input hex[:128]={}",
            hex_prefix(cert_bytes)
        ),
    }
    assert_pair_untouched(dir, cert_bytes, key_snap, label);
    expect_control_reload(dir, control, label);
}

#[test]
fn generate_then_reload_control_is_stable() {
    let tmp = tempdir().expect("tempdir");
    let dir = tmp.path().join("pair");
    match load_or_generate(&dir.join("cert.pem"), &dir.join("key.pem"), vec![]) {
        Ok(loaded) => assert!(loaded.generated, "first call must generate"),
        Err(e) => panic!("generation refused: {e:?}"),
    }
    let (cert_snap, key_snap) = read_pair(&dir);
    let dir2 = dir.clone();
    let cert_snap2 = cert_snap.clone();
    let key_snap2 = key_snap.clone();
    let input = cert_snap.clone();
    run_case("reload-control", &input, move || {
        match reload_generated_flag(&dir2) {
            Ok(false) => {}
            other => panic!("control reload not stable: {other:?}"),
        }
        assert_pair_untouched(&dir2, &cert_snap2, &key_snap2, "reload-control");
    });
}

#[test]
fn half_present_pairs_refuse_with_typed_variant_and_preserve() {
    let tmp = tempdir().expect("tempdir");
    let dir = tmp.path().join("pair");
    let control = seed_pair(&dir);
    let key_snap = fs::read(dir.join("key.pem")).expect("read key");

    let dir2 = dir.clone();
    let control2 = control.clone();
    let key_snap2 = key_snap.clone();
    let input = control.clone();
    run_case("cert-only", &input, move || {
        fs::remove_file(dir2.join("key.pem")).expect("remove key");
        match load_or_generate(&dir2.join("cert.pem"), &dir2.join("key.pem"), vec![]) {
            Err(TlsError::Mismatched {
                cert_exists: true,
                key_exists: false,
            }) => {}
            other => panic!(
                "cert-only: expected Mismatched{{true,false}}, got {:?}",
                other.err()
            ),
        }
        assert!(!dir2.join("key.pem").exists(), "cert-only: key was created");
        assert_eq!(
            fs::read(dir2.join("cert.pem")).expect("read cert"),
            control2,
            "cert-only: cert bytes mutated by the SUT"
        );
        fs::write(dir2.join("key.pem"), &key_snap2).expect("restore key");
        expect_control_reload(&dir2, &control2, "cert-only-preserve");
    });

    let dir3 = dir.clone();
    let control3 = control.clone();
    let key_snap3 = key_snap.clone();
    let input = key_snap.clone();
    run_case("key-only", &input, move || {
        fs::remove_file(dir3.join("cert.pem")).expect("remove cert");
        match load_or_generate(&dir3.join("cert.pem"), &dir3.join("key.pem"), vec![]) {
            Err(TlsError::Mismatched {
                cert_exists: false,
                key_exists: true,
            }) => {}
            other => panic!(
                "key-only: expected Mismatched{{false,true}}, got {:?}",
                other.err()
            ),
        }
        assert!(
            !dir3.join("cert.pem").exists(),
            "key-only: cert was created"
        );
        assert_eq!(
            fs::read(dir3.join("key.pem")).expect("read key"),
            key_snap3,
            "key-only: key bytes mutated by the SUT"
        );
        fs::write(dir3.join("cert.pem"), &control3).expect("restore cert");
        expect_control_reload(&dir3, &control3, "key-only-preserve");
    });
}

/// Mismatched cert/key pair must be a typed refusal. Asserted at the public
/// boundary only: both pairs are produced by the crate's own generator, and
/// rustls (0.23.x, `ServerConfig::builder().with_single_cert` ->
/// `CertifiedKey::from_der` -> `keys_match`) rejects a private key whose
/// SPKI does not match the certificate, surfacing here as
/// `TlsError::Build`. No private-crate implementation was run by this test.
#[test]
fn mismatched_pair_refuses_typed_and_preserves() {
    let tmp = tempdir().expect("tempdir");
    let dir_a = tmp.path().join("pair_a");
    let dir_b = tmp.path().join("pair_b");
    let cert_a = seed_pair(&dir_a);
    let cert_b = seed_pair(&dir_b);
    let key_a = fs::read(dir_a.join("key.pem")).expect("read key a");
    let key_b = fs::read(dir_b.join("key.pem")).expect("read key b");
    let dir_a2 = dir_a.clone();
    let dir_a3 = dir_a.clone();
    let cert_a2 = cert_a.clone();
    let cert_a3 = cert_a.clone();
    let key_b2 = key_b.clone();
    let input = key_b.clone();

    run_case("cross-key", &input, move || {
        fs::write(dir_a2.join("key.pem"), &key_b2).expect("swap key");
        match load_or_generate(&dir_a2.join("cert.pem"), &dir_a2.join("key.pem"), vec![]) {
            Err(TlsError::Build(_)) => {}
            Err(e) => panic!("cross-key: expected TlsError::Build, got {e:?}"),
            Ok(_) => panic!("cross-key: mismatched cert/key pair accepted"),
        }
        assert_pair_untouched(&dir_a2, &cert_a2, &key_b2, "cross-key");
    });
    fs::write(dir_a.join("key.pem"), &key_a).expect("restore key a");

    let input = cert_b.clone();
    run_case("cross-cert", &input, move || {
        fs::write(dir_a3.join("cert.pem"), &cert_b).expect("swap cert");
        match load_or_generate(&dir_a3.join("cert.pem"), &dir_a3.join("key.pem"), vec![]) {
            Err(TlsError::Build(_)) => {}
            Err(e) => panic!("cross-cert: expected TlsError::Build, got {e:?}"),
            Ok(_) => panic!("cross-cert: mismatched cert/key pair accepted"),
        }
        assert_pair_untouched(&dir_a3, &cert_b, &key_a, "cross-cert");
        expect_control_reload(&dir_a3, &cert_a3, "cross-cert-preserve");
    });
}

#[test]
fn every_proper_cert_prefix_refuses_typed() {
    let tmp = tempdir().expect("tempdir");
    let dir = tmp.path().join("pair");
    let control = seed_pair(&dir);
    let key_snap = fs::read(dir.join("key.pem")).expect("read key");
    let len = control.len();

    let dir2 = dir.clone();
    let control2 = control.clone();
    let key_snap2 = key_snap.clone();
    run_case("prefix-0-empty", &[], move || {
        expect_build_refusal(&dir2, &[], &key_snap2, "prefix-0-empty", &control2);
    });

    for off in 1..len {
        // A cut that only drops the trailing line break leaves the complete
        // certificate: it is not a truncated record and loads as usual.
        if control[..off].trim_ascii_end() == control.trim_ascii_end() {
            continue;
        }
        let label = format!("prefix-{off}");
        let dir2 = dir.clone();
        let prefix = control[..off].to_vec();
        let control2 = control.clone();
        let key_snap2 = key_snap.clone();
        let input = prefix.clone();
        let label_in = label.clone();
        run_case(&label_in, &input, move || {
            // The brief demands a typed refusal for every proper prefix.
            expect_build_refusal(&dir2, &prefix, &key_snap2, &label, &control2);
        });
    }
}

#[test]
fn single_byte_cert_replacements_refuse_or_stay_stable() {
    let tmp = tempdir().expect("tempdir");
    let dir = tmp.path().join("pair");
    let control = seed_pair(&dir);
    let key_snap = fs::read(dir.join("key.pem")).expect("read key");
    let len = control.len();

    for off in (0..len).step_by(512) {
        for byte in [0x00u8, 0xff, 0x7f, 0x80] {
            if control[off] == byte {
                continue;
            }
            let label = format!("replace-{off}-{byte:02x}");
            let mut mutated = control.clone();
            mutated[off] = byte;
            let dir2 = dir.clone();
            let control2 = control.clone();
            let key_snap2 = key_snap.clone();
            let input = mutated.clone();
            let label_in = label.clone();
            run_case(&label_in, &input, move || {
                expect_refusal_or_stable(&dir2, &mutated, &key_snap2, &label, &control2);
            });
        }
    }
}

#[test]
fn trailing_bytes_after_cert_end_refuse_or_stay_stable() {
    let tmp = tempdir().expect("tempdir");
    let dir = tmp.path().join("pair");
    let control = seed_pair(&dir);
    let key_snap = fs::read(dir.join("key.pem")).expect("read key");
    let mut trailing = control.clone();
    trailing.extend_from_slice(&[0x41u8; 64]);
    let dir2 = dir.clone();
    let control2 = control.clone();
    let key_snap2 = key_snap.clone();
    let input = trailing.clone();

    run_case("trailing-bytes", &input, move || {
        // Trailing data after the END marker sits outside any BEGIN/END
        // section, and the cached PEM reader (rustls' pem_slice_iter) ignores
        // bytes outside sections, so a stable Ok is the expected leniency; a
        // TlsError::Build refusal is the other typed-valid outcome. Both arms
        // are asserted explicitly; no other outcome is accepted.
        expect_refusal_or_stable(&dir2, &trailing, &key_snap2, "trailing-bytes", &control2);
    });
}

#[test]
fn crlf_transformed_pair_remains_accepted() {
    let tmp = tempdir().expect("tempdir");
    let dir = tmp.path().join("pair");
    let control = seed_pair(&dir);
    let (cert_lf, key_lf) = read_pair(&dir);
    assert!(
        cert_lf.contains(&b'\n'),
        "generated cert pem is LF-terminated"
    );
    let crlf = |bytes: &[u8]| {
        let mut out = Vec::with_capacity(bytes.len() * 2);
        for &byte in bytes {
            if byte == b'\n' {
                out.push(b'\r');
            }
            out.push(byte);
        }
        out
    };
    let cert_crlf = crlf(&cert_lf);
    let key_crlf = crlf(&key_lf);
    let dir2 = dir.clone();
    let cert_crlf2 = cert_crlf.clone();
    let key_crlf2 = key_crlf.clone();
    let key_lf2 = key_lf.clone();
    let input = cert_crlf.clone();

    run_case("crlf-pair", &input, move || {
        fs::write(dir2.join("cert.pem"), &cert_crlf2).expect("write crlf cert");
        fs::write(dir2.join("key.pem"), &key_crlf2).expect("write crlf key");
        match reload_generated_flag(&dir2) {
            Ok(false) => {}
            other => panic!("crlf-pair: CRLF pair not accepted: {other:?}"),
        }
        assert_pair_untouched(&dir2, &cert_crlf2, &key_crlf2, "crlf-pair");
        fs::write(dir2.join("key.pem"), &key_lf2).expect("restore crlf key");
    });
    expect_control_reload(&dir, &control, "crlf-pair-preserve");
}

#[test]
fn one_mib_pem_padding_stays_bounded_typed() {
    let tmp = tempdir().expect("tempdir");
    let dir = tmp.path().join("pair");
    let control = seed_pair(&dir);
    let key_snap = fs::read(dir.join("key.pem")).expect("read key");
    let mut padded = control.clone();
    padded.reserve(1024 * 1024);
    while padded.len() < 1024 * 1024 {
        padded.push(b'\n');
    }
    let dir2 = dir.clone();
    let control2 = control.clone();
    let key_snap2 = key_snap.clone();
    let input = padded.clone();

    run_case("1mib-padding", &input, move || {
        // Whitespace padding to 1 MiB: the crate's size cap is 1 MiB exactly,
        // so no size-cap refusal fires here. Measure requested allocation
        // bytes around the synchronous call only, after the fixture is written
        // and outside the accepted-control reload: read_pem_file reads the
        // whole file into an owned String, so the total must reach the padded
        // file size.
        fs::write(dir2.join("cert.pem"), &padded).expect("write padded cert");
        let guard = ArmedAllocGuard::arm();
        let outcome = load_or_generate(&dir2.join("cert.pem"), &dir2.join("key.pem"), vec![]);
        let requested = guard.disarm_total();
        assert!(
            requested >= 1024 * 1024,
            "1mib-padding: requested allocation {requested} < 1 MiB; the whole \
             file was not allocated (tls.rs whole-file read)"
        );
        match outcome {
            Err(TlsError::Build(_)) => {}
            Ok(loaded) => {
                assert!(!loaded.generated, "1mib-padding: regenerated");
                match reload_generated_flag(&dir2) {
                    Ok(false) => {}
                    other => panic!("1mib-padding: not stable on reload: {other:?}"),
                }
            }
            Err(e) => panic!("1mib-padding: expected Build or stable Ok, got {e:?}"),
        }
        assert_pair_untouched(&dir2, &padded, &key_snap2, "1mib-padding");
        expect_control_reload(&dir2, &control2, "1mib-padding-control");
    });
}

#[test]
fn directory_at_cert_path_refuses_io() {
    let tmp = tempdir().expect("tempdir");
    let dir = tmp.path().join("pair");
    let control = seed_pair(&dir);
    let key_snap = fs::read(dir.join("key.pem")).expect("read key");
    let cert_path = dir.join("cert.pem");
    fs::remove_file(&cert_path).expect("remove cert file");
    fs::create_dir(&cert_path).expect("place directory at cert path");
    let dir2 = dir.clone();
    let key_snap2 = key_snap.clone();
    let control2 = control.clone();
    let input = key_snap.clone();

    run_case("dir-at-cert", &input, move || {
        match load_or_generate(&dir2.join("cert.pem"), &dir2.join("key.pem"), vec![]) {
            Err(TlsError::Io(_)) => {}
            other => panic!("dir-at-cert: expected TlsError::Io, got {:?}", other.err()),
        }
        assert!(
            dir2.join("cert.pem").is_dir(),
            "dir-at-cert: directory was replaced"
        );
        assert_eq!(
            fs::read(dir2.join("key.pem")).expect("read key"),
            key_snap2,
            "dir-at-cert: key bytes mutated by the SUT"
        );
        fs::remove_dir(dir2.join("cert.pem")).expect("remove directory");
        expect_control_reload(&dir2, &control2, "dir-at-cert-preserve");
    });
}

#[test]
fn pseudo_random_cert_blobs_refuse_typed() {
    let tmp = tempdir().expect("tempdir");
    let dir = tmp.path().join("pair");
    let control = seed_pair(&dir);
    let key_snap = fs::read(dir.join("key.pem")).expect("read key");
    let mut rng = Xorshift(0x2545F4914F6CDD1D);

    for i in 0..8 {
        let mut blob = vec![0u8; 4096];
        rng.fill(&mut blob);
        let label = format!("random-{i}");
        let dir2 = dir.clone();
        let key_snap2 = key_snap.clone();
        let control2 = control.clone();
        let input = blob.clone();
        let label_in = label.clone();
        run_case(&label_in, &input, move || {
            expect_build_refusal(&dir2, &blob, &key_snap2, &label, &control2);
        });
    }
}

#[test]
fn key_pem_absent_from_refusal_text() {
    let tmp = tempdir().expect("tempdir");
    let dir = tmp.path().join("pair");
    let control = seed_pair(&dir);
    let key_pem = fs::read_to_string(dir.join("key.pem")).expect("read key pem");
    assert!(!key_pem.is_empty(), "seeded key pem is non-empty");
    let dir2 = dir.clone();
    let key_pem2 = key_pem.clone();
    let input = control.clone();

    run_case("key-leak", &input, move || {
        fs::write(dir2.join("cert.pem"), &control[..control.len() / 2]).expect("truncate cert");
        let err = load_or_generate(&dir2.join("cert.pem"), &dir2.join("key.pem"), vec![])
            .err()
            .expect("truncated cert must be refused");
        assert!(matches!(err, TlsError::Build(_)));
        let text = err.to_string();
        assert!(
            !text.contains(key_pem2.as_str()),
            "key pem material leaked into refusal text: {text}"
        );
    });
}

#[cfg(unix)]
#[test]
fn generated_key_mode_is_0600() {
    let tmp = tempdir().expect("tempdir");
    let dir = tmp.path().join("pair");
    seed_pair(&dir);
    let mode = fs::metadata(dir.join("key.pem"))
        .expect("key metadata")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600, "generated key file mode is not 0600");
}

/// A certificate file over the crate's documented size cap (1 MiB,
/// `MAX_PEM_FILE_BYTES` in tls.rs) must be refused with the typed size-limit
/// build error before its content is read into memory.
#[test]
fn oversize_16mib_cert_refused_with_size_limit() {
    let tmp = tempdir().expect("tempdir");
    let dir = tmp.path().join("pair");
    let control = seed_pair(&dir);
    let key_snap = fs::read(dir.join("key.pem")).expect("read key");
    let key_snap2 = key_snap.clone();
    let control2 = control.clone();
    // Valid-looking PEM padding: the generated cert bytes, newline-padded to
    // exactly 16 MiB. Diagnostic hex uses the fixture's own first bytes.
    let mut hostile = control.clone();
    hostile.resize(16 * 1024 * 1024, b'\n');
    let hostile_prefix = hostile[..128].to_vec();
    let dir2 = dir.clone();

    run_case("16mib-cert", &hostile_prefix, move || {
        fs::write(dir2.join("cert.pem"), &hostile).expect("write 16 mib cert");
        match load_or_generate(&dir2.join("cert.pem"), &dir2.join("key.pem"), vec![]) {
            Err(TlsError::Build(msg)) => assert!(
                msg.contains("size limit"),
                "no size-cap refusal for a 16 MiB cert; build error was: {msg}"
            ),
            Err(e) => panic!("expected size-limit Build refusal, got {e:?}"),
            Ok(_) => panic!("16 MiB hostile cert accepted"),
        }
        assert_pair_untouched(&dir2, &hostile, &key_snap2, "16mib");
        expect_control_reload(&dir2, &control2, "16mib-preserve");
    });
}
