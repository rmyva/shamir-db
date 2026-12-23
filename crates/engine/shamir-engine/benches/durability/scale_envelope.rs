//! SCALE-ENVELOPE-1M (#2134) bench crate root — tracked wrapper owning
//! `fn main` and the peak allocator installation. The harness IS
//! `bench_scale_tool::Harness`: the phase runner (`entry::run`) is
//! registered as ONE fixed-iteration async workload and `Harness::run`
//! drives it, so all phase timing/report output (the `SCALE_PHASE` /
//! `SCALE_NOTE` / `SCALE_SUMMARY` lines with their own timers) is produced
//! unchanged inside the workload; `SHAMIR_SCALE_ENVELOPE_ROWS` and every
//! other env knob stay fully configurable. The full phase documentation,
//! including the execution order of every mode, lives in
//! `benches/scale_envelope/main.rs`.

// `entry`'s own submodules (`build`, `fixture`, `model`, `reopen`,
// `writer`) resolve relative to the directory of the file named here.
#[path = "../scale_envelope/main.rs"]
mod entry;

use bench_scale_tool::Harness;
use shamir_bench_utils::install_peak_alloc;
use std::sync::atomic::{AtomicBool, Ordering};

install_peak_alloc!();

fn main() {
    // NEVER calibrate or rescale this bench: the workload is ONE-SHOT and
    // DESTRUCTIVE (multi-GB fixtures, concurrent writers, DDL, physical
    // drop/reopen). `--calibrate` and `--scale` / `BENCH_SCALE` would
    // repeat or multiply the workload against already-mutated storage —
    // refuse BEFORE registering anything. There is NO hand-pinned manifest
    // line: repo policy forbids hand-editing the tracked `bench-iters.txt`.
    // On a normal `Harness::run` with the workload key missing, the Harness
    // JIT-calibrates it: the FIRST closure invocation (calibration's warm-
    // up call) executes the one permitted runner; every later closure
    // invocation is a SILENT no-op (the once-guard below, no output), so
    // implicit calibration can call it many times without re-running the
    // lifecycle or spamming output. The Harness then writes its own
    // generated entry to `bench-iters.txt` when such a run happens; the
    // count is meaningless for this one-shot cell but harmless.
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--calibrate" || a == "--scale")
        || std::env::var("BENCH_SCALE").is_ok()
    {
        println!(
            "SCALE_ERROR error=calibration_refused bench=scale_envelope \
             reason=one_shot_destructive_lifecycle guard=run_once"
        );
        std::process::exit(1);
    }
    // Harness's own untimed warm-up + pinned/JIT-calibrated iteration(s)
    // cannot execute the destructive lifecycle more than ONCE: the first
    // invocation runs the real phase runner; every later invocation is a
    // silent no-op (implicit calibration may call it many times).
    let ran = AtomicBool::new(false);
    let mut h = Harness::new("scale_envelope", env!("CARGO_MANIFEST_DIR"));
    h.bench_async("scale_envelope", move || {
        let first = !ran.swap(true, Ordering::SeqCst);
        async move {
            if first {
                entry::run().await;
            }
        }
    });
    h.run();
}
